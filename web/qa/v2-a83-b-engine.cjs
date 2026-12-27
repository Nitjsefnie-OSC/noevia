#!/usr/bin/env node
// Browser check: A83 Piece B Engine controls (Items 9 Auto-Tune, 13 Will it fit? in EngineDrawer,
// 14 Evidence re-import & vision recheck, 17 Remote machine served models & tuning) across
// 1280px, 393px, 320px, dark/true-black, and German (de-DE) against the stand-in server.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
let PORT = 0;
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let BASE = `http://127.0.0.1:${PORT}`;

const SIZES = {
  desktop: { viewport: { width: 1280, height: 800 } },
  phone393: { viewport: { width: 393, height: 852 }, isMobile: true, hasTouch: true },
  phone320: { viewport: { width: 320, height: 640 }, isMobile: true, hasTouch: true },
};

let failed = 0;
let passed = 0;
const check = (ok, m) => {
  if (ok) passed += 1;
  else failed += 1;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`);
};
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub(env = {}) {
  PORT = takePort();
  BASE = `http://127.0.0.1:${PORT}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_ENGINE_VIEW: '1', QA_A83_B: '1', ...env },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return child; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

async function signIn(p) {
  await p.locator('[data-engine-unified], input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 45000 });
  if (await p.locator('[data-engine-unified]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(800); }
}

async function openEngine(browser, sizeKey, { scheme = 'dark', locale = 'en-GB', trueBlack = false, hash = '/#/engine' } = {}) {
  const ctx = await browser.newContext({ ...SIZES[sizeKey], locale, colorScheme: scheme });
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.addInitScript(({ oled, light }) => {
    try {
      localStorage.setItem('noevia.v2.theme', JSON.stringify(light ? 'light' : 'dark'));
      if (oled) localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true }));
      else localStorage.removeItem('noevia.v2.appearance');
    } catch { /* ignore */ }
  }, { oled: trueBlack, light: scheme === 'light' });
  await p.goto(BASE + hash);
  await p.waitForTimeout(500);
  await signIn(p);
  if (!(await p.locator('[data-engine-unified]').count())) await p.goto(BASE + hash);
  await p.locator('[data-engine-unified]').waitFor({ state: 'visible', timeout: 45000 });
  await p.waitForTimeout(500);
  return { ctx, p, errors };
}

const overflowPx = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    console.log(`FAIL: ${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  let stub;
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    stub = await startStub();

    // ── 1. Desktop 1280 dark (true black): Items 9, 13, 14, 17 full flows ──
    {
      const { ctx, p, errors } = await openEngine(browser, 'desktop', { scheme: 'dark', trueBlack: true, hash: '/#/engine/autotune' });
      // Wait for Auto-tune panel
      await p.locator('[data-autotune-panel]').waitFor({ state: 'visible', timeout: 30000 });
      await p.locator('[data-autotune-start]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-autotune-untuned]').waitFor({ state: 'visible', timeout: 15000 });

      // True black background stays #000000
      const bgColor = await p.evaluate(() => getComputedStyle(document.body).backgroundColor);
      check(bgColor === 'rgb(0, 0, 0)' || bgColor === 'rgba(0, 0, 0, 1)', `true black theme stays black (${bgColor})`);
      check((await overflowPx(p)) <= 1, 'desktop 1280 autotune has no horizontal overflow');

      // Put back my settings (#4918): quiet row, long-version row, keyboard open + confirm dialog, restore, long mode copy, and hand-tuned sentence
      const keptNote = await p.locator('[data-autotune-start-controls] [data-autotune-kept-note]').innerText();
      check(/Your settings are kept first\. You can put them back here\./.test(keptNote), 'Put-back: kept-before-start line rendered');
      await p.locator('[data-autotune-restore-row]').waitFor({ state: 'visible', timeout: 10000 });
      await p.locator('[data-autotune-restore-long-row]').waitFor({ state: 'visible', timeout: 10000 });
      const rowTxt = await p.locator('[data-autotune-restore-row]').innerText();
      const longRowTxt = await p.locator('[data-autotune-restore-long-row]').innerText();
      check(/Your settings from before the tune are kept/.test(rowTxt), 'Put-back: quiet snapshot row rendered under model result');
      check(/Your settings for the long version from before the tune are kept/.test(longRowTxt), 'Put-back: separate long-version snapshot row rendered');
      await p.locator('[data-autotune-restore-row]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(150);
      await shot(p, '11-desktop-put-back-row');

      // Keyboard activation of "Put back my settings" -> confirm dialog warns about replacing later manual changes
      await p.locator('[data-autotune-restore]').focus();
      await p.keyboard.press('Enter');
      await p.locator('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]').waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForFunction(() => {
        const dlg = document.querySelector('[role="alertdialog"]');
        return !!dlg && parseFloat(getComputedStyle(dlg).opacity) >= 0.99;
      }, { timeout: 5000 });
      await p.waitForTimeout(80);
      const restoreDlgTxt = await p.locator('[role="alertdialog"]').innerText();
      check(
        /Everything set for this model since .* is replaced, also changes made by hand\. Chat pauses for a moment while the model loads again\./.test(restoreDlgTxt),
        'Put-back: confirm dialog states later hand changes are replaced and brief reload pause',
      );
      await shot(p, '12-desktop-put-back-confirm');
      await p.locator('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 10000 });
      await p.locator('[data-autotune-restore-notice]:has-text("Your settings are back.")').waitFor({ state: 'visible', timeout: 10000 });
      check((await p.locator('[data-autotune-restore-row]').count()) === 0, 'Put-back: snapshot row disappears after restore');

      // Long mode note says separate long version and leaves own settings alone; long-version row restores independently
      await p.locator('[data-autotune-mode="long"]').click();
      await p.locator('[data-autotune-long-note]').waitFor({ state: 'visible', timeout: 5000 });
      const longNoteTxt = await p.locator('[data-autotune-long-note]').innerText();
      check(/This makes a separate long version\. Your own settings stay as they are\./.test(longNoteTxt), 'Put-back: Long mode shows truthful separate-version note');
      check((await p.locator('[data-autotune-start-controls] [data-autotune-kept-note]').count()) === 0, 'Put-back: Long mode does not show kept-before-start');
      await p.locator('[data-autotune-mode="fast"]').click();
      await p.locator('[data-autotune-restore-long]').click();
      await p.locator('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]').waitFor({ state: 'visible', timeout: 10000 });
      await p.locator('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 10000 });
      await p.locator('[data-autotune-restore-notice]:has-text("Your settings are back.")').waitFor({ state: 'visible', timeout: 10000 });
      check((await p.locator('[data-autotune-restore-long-row]').count()) === 0, 'Put-back: long-version snapshot row disappears after restore');

      // Switch picker to hand-tuned model -> verify exact hand-made sentence and no Start button
      const modelSelect = p.locator('[data-engine-disclosure="autotune"] select').first();
      await modelSelect.selectOption('Synthetic-Hand-Tuned');
      await p.locator('[data-autotune-hands-off]').waitFor({ state: 'visible', timeout: 10000 });
      const handsOffTxt = await p.locator('[data-autotune-hands-off]').innerText();
      check(/Auto-tune leaves this model alone\. Its settings were made by hand\./.test(handsOffTxt), 'Put-back: hand-tuned model shows exact hands-off sentence');
      check((await p.locator('[data-autotune-start]').count()) === 0, 'Put-back: hand-tuned model offers no Start button');
      await p.locator('[data-autotune-hands-off]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(150);
      await shot(p, '13-desktop-hand-tuned');
      await modelSelect.selectOption('Synthetic-27B');
      await p.locator('[data-autotune-start]').waitFor({ state: 'visible', timeout: 10000 });

      // Item 9: toggle Q5 KV cache -> verify server-returned q5_0 appears
      await p.locator('[data-autotune-q5]').click();
      await p.locator('[data-autotune-kv-list]:has-text("q5_0")').waitFor({ state: 'visible', timeout: 10000 });
      check(true, 'Item 9: Q5 KV setting updates from server response');
      await shot(p, '01-desktop-autotune-idle');

      // Item 9: start auto-tune -> confirm dialog -> running -> stop (202 async Stopping... -> cancelled) -> dismiss
      await p.locator('[data-autotune-start]').click();
      await p.locator('[data-autotune-confirm-go]').waitFor({ state: 'visible', timeout: 10000 });
      // Wait until the AlertDialog fade-in animation (--dur-md: 240ms) finishes so the dialog is fully opaque.
      await p.waitForFunction(() => {
        const dlg = document.querySelector('[role="alertdialog"]');
        return !!dlg && parseFloat(getComputedStyle(dlg).opacity) >= 0.99;
      }, { timeout: 5000 });
      await p.waitForTimeout(80);
      const confirmTxt = await p.locator('[role="alertdialog"]').innerText();
      check(/graphics cards/i.test(confirmTxt) && /slower or wait/i.test(confirmTxt), 'Item 9: start confirm warns about GPU & chat slowdown');
      await shot(p, '02-desktop-autotune-confirm');
      await p.locator('[data-autotune-confirm-go]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 10000 });
      await p.locator('[data-autotune-cancel]').waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForTimeout(250);
      check((await p.locator('[data-autotune-start]').count()) === 0, 'Item 9: start hidden while running');
      await shot(p, '03-desktop-autotune-running');
      await p.locator('[data-autotune-cancel]').click();
      // Real Rust returns 202 with status:'running' first: UI must hold "Stopping..." until the follow-up poll reports cancelled.
      await p.locator('[data-autotune-cancel]:has-text("Stopping")').waitFor({ state: 'visible', timeout: 5000 });
      check(true, 'Item 9: cancel holds Stopping... while server answers 202 running');
      await p.locator('[data-autotune-resume]').waitFor({ state: 'visible', timeout: 10000 });
      await p.locator('[data-autotune-clear]').waitFor({ state: 'visible', timeout: 10000 });
      check(true, 'Item 9: cancel transitions to resume and dismiss once server reports cancelled');
      await p.locator('[data-autotune-clear]').click();
      await p.locator('[data-autotune-start]').waitFor({ state: 'visible', timeout: 10000 });
      check(true, 'Item 9: dismiss clears finished run');

      // Item 14: Evidence re-import & vision recheck
      await p.locator('[data-evidence-import]').scrollIntoViewIfNeeded();
      await p.locator('[data-evidence-import]').click();
      await p.locator('[data-evidence-external]:has-text("Apache-2.0")').waitFor({ state: 'visible', timeout: 10000 });
      check(true, 'Item 14: model card evidence re-imported from server');
      await p.locator('[data-evidence-recheck-vision]').click();
      await p.locator('[data-evidence-recheck-confirm]').waitFor({ state: 'visible', timeout: 10000 });
      const visionDlg = await p.locator('[role="alertdialog"]').innerText();
      check(/graphics cards/i.test(visionDlg) && /slower or wait/i.test(visionDlg), 'Item 14: vision recheck warns about GPU & chat slowdown');
      await p.locator('[data-evidence-recheck-confirm]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 10000 });
      await p.locator('[data-evidence-category="vision"]:has-text("Verified")').waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForTimeout(250);
      check(true, 'Item 14: vision recheck updates category to Verified');
      await shot(p, '04-desktop-evidence');

      // Item 17: Remote machine served models & tuning
      await p.locator('[data-machine-models-toggle="qa-m1"]').scrollIntoViewIfNeeded();
      await p.locator('[data-machine-models-toggle="qa-m1"]').click();
      await p.locator('[data-machine-check-models="qa-m1"]').click();
      await p.locator('[data-machine-models-list="qa-m1"]:has-text("Synthetic-Remote-70B")').waitFor({ state: 'visible', timeout: 10000 });
      check(true, 'Item 17: remote machine served models listed on demand');
      await p.locator('[data-machine-tune-start="chatSmart"]').click();
      await p.locator('[data-machine-tune-confirm-go]').waitFor({ state: 'visible', timeout: 10000 });
      const machDlg = await p.locator('[role="alertdialog"]').innerText();
      check(/graphics cards/i.test(machDlg) && /slower or wait/i.test(machDlg), 'Item 17: remote tune confirm warns about GPU & chat slowdown');
      await p.locator('[data-machine-tune-confirm-go]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 10000 });
      await p.locator('[data-machine-tune-abort]').waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForTimeout(250);
      check((await p.locator('[data-machine-tune-start="chatSmart"]').count()) === 0, 'Item 17: remote start hidden while running');
      await shot(p, '05-desktop-machines-running');
      await p.locator('[data-machine-tune-abort]').click();
      await p.locator('[data-machine-tune-outcome="chatSmart"]').waitFor({ state: 'visible', timeout: 10000 });
      check(true, 'Item 17: remote measurement stopped cleanly');

      // Item 13: "Will it fit?" inside Engine Drawer
      const pill = p.locator('[data-settings-engine], [data-engine-pill], button[aria-controls="v2-engine-drawer"]').first();
      await pill.click();
      await p.locator('[data-engine-drawer]').waitFor({ state: 'visible', timeout: 10000 });
      const estToggle = p.locator('[data-engine-drawer] [data-estimate-toggle]').first();
      await estToggle.scrollIntoViewIfNeeded();
      await estToggle.click();
      await p.locator('[data-engine-drawer] [data-estimate-verdict]').waitFor({ state: 'visible', timeout: 10000 });
      await p.locator('[data-engine-drawer] [data-estimate-rec]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(200);
      const disclaimer = await p.locator('[data-engine-drawer] [data-estimate-disclaimer]').innerText();
      check(/estimate only/i.test(disclaimer), 'Item 13: drawer estimate states it is an estimate');
      await shot(p, '06-desktop-drawer-estimate');
      await p.locator('[data-engine-drawer] [data-estimate-ctx]').selectOption('32768');
      await p.locator('[data-engine-drawer] [data-estimate-kv]').selectOption('bf16');
      const vAttr = await p.locator('[data-engine-drawer] [data-estimate-verdict]').getAttribute('data-estimate-verdict');
      check(vAttr === 'no', `Item 13: drawer estimate updates verdict to Too big (got ${vAttr})`);
      check(errors.length === 0, `desktop 1280 had zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }

    // ── 2. Phone 393px (light) & 320px (dark) + German 320px & 1280px ──
    for (const cfg of [
      { name: '07-phone393-autotune', size: 'phone393', scheme: 'light', locale: 'en-GB', hash: '/#/engine/autotune' },
      { name: '08-phone320-autotune', size: 'phone320', scheme: 'dark', locale: 'en-GB', hash: '/#/engine/autotune' },
      { name: '09-german-desktop-autotune', size: 'desktop', scheme: 'dark', locale: 'de-DE', hash: '/#/engine/autotune' },
      { name: '10-german-phone320-machines', size: 'phone320', scheme: 'dark', locale: 'de-DE', hash: '/#/engine/machines' },
      { name: '14-german-phone320-autotune', size: 'phone320', scheme: 'dark', locale: 'de-DE', hash: '/#/engine/autotune' },
    ]) {
      const { ctx, p, errors } = await openEngine(browser, cfg.size, cfg);
      if (cfg.hash.endsWith('autotune')) {
        await p.locator('[data-autotune-panel]').waitFor({ state: 'visible', timeout: 30000 });
        if (cfg.name === '14-german-phone320-autotune') {
          await p.locator('[data-autotune-restore-row]').waitFor({ state: 'visible', timeout: 10000 });
          await p.locator('[data-autotune-restore-row]').scrollIntoViewIfNeeded();
        } else {
          await p.locator('[data-autotune-start]').scrollIntoViewIfNeeded();
        }
      } else {
        await p.locator('[data-machine-models-toggle="qa-m1"]').waitFor({ state: 'visible', timeout: 30000 });
        await p.locator('[data-machine-models-toggle="qa-m1"]').scrollIntoViewIfNeeded();
        await p.locator('[data-machine-models-toggle="qa-m1"]').click();
        await p.locator('[data-machine-check-models="qa-m1"]').click();
        await p.locator('[data-machine-models-list="qa-m1"]').waitFor({ state: 'visible', timeout: 10000 });
      }
      const ov = await overflowPx(p);
      check(ov <= 1, `${cfg.name}: no horizontal overflow (${ov}px)`);
      if (cfg.size !== 'desktop') {
        const minTouch = await p.evaluate(() => {
          const els = [...document.querySelectorAll('[data-autotune-start], [data-autotune-restore], [data-autotune-scan], [data-evidence-import], [data-machine-check-models], [data-machine-tune-start]')].filter((e) => e.offsetParent !== null);
          return els.map((e) => ({ tag: e.tagName, h: Math.round(e.getBoundingClientRect().height) }));
        });
        check(minTouch.every((x) => x.h >= 44), `${cfg.name}: touch targets >= 44px (${JSON.stringify(minTouch)})`);
      }
      if (cfg.locale === 'de-DE') {
        const bodyTxt = await p.locator('[data-engine-unified]').innerText();
        check(/Nicht optimierte|Bereitgestellte Modelle/.test(bodyTxt), `${cfg.name}: German translations rendered`);
        if (cfg.name === '14-german-phone320-autotune') {
          check(/Meine Einstellungen zurückholen/.test(bodyTxt), `${cfg.name}: German Put-back button rendered`);
          const fitsRow = await p.evaluate(() => {
            const row = document.querySelector('[data-autotune-restore-row]');
            const btn = document.querySelector('[data-autotune-restore]');
            if (!row || !btn) return false;
            return btn.getBoundingClientRect().right <= row.getBoundingClientRect().right + 1;
          });
          check(fitsRow, `${cfg.name}: German Put-back button fits cleanly inside its row`);
        }
      }
      if (cfg.scheme === 'light') {
        const bg = await p.evaluate(() => getComputedStyle(document.body).backgroundColor);
        const m = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(bg);
        check(!!m && Number(m[1]) > 200 && Number(m[2]) > 200 && Number(m[3]) > 200, `${cfg.name}: light theme renders light background (${bg})`);
      }
      await shot(p, cfg.name);
      check(errors.length === 0, `${cfg.name}: zero page errors (${errors.join('; ')})`);
      await ctx.close();
    }
  } finally {
    if (browser) await browser.close();
    if (stub) await stopStub(stub);
  }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
