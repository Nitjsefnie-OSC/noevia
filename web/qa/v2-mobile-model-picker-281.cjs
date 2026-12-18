#!/usr/bin/env node
// Playwright reproducer + verification for #281: on mobile (390x844, hasTouch, isMobile),
// tapping the empty-chat composer's Auto model chip must open the Vaul bottom sheet
// (aria-expanded="true", dialog/list visible) and choosing a model must close it.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31792);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', QA_PER_CHAT_MODEL: '1' },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
    const p = await ctx.newPage();
    const pageErrors = [];
    p.on('pageerror', (e) => pageErrors.push(e.message));

    await p.goto(BASE + '/');
    await p.waitForTimeout(600);
    await signIn(p);

    const chip = p.locator('button[aria-label^="Model "]').first();
    await chip.waitFor({ state: 'visible', timeout: 10000 });
    await p.waitForTimeout(400);

    const hitOk = await p.evaluate(() => {
      const b = document.querySelector('button[aria-label^="Model "]');
      if (!b) return false;
      const r = b.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return r.width > 0 && r.height > 0 && (hit === b || b.contains(hit));
    });
    check(hitOk, '390x844 model chip is visible and hit-testable at its centre');
    check((await chip.getAttribute('aria-expanded')) === 'false', 'model chip starts collapsed (aria-expanded=false)');
    await shot(p, '01-mobile-chip');

    await p.evaluate(() => {
      window.__chipTapRects = {};
      const b = document.querySelector('button[aria-label^="Model "]');
      document.addEventListener('pointerdown', () => {
        window.__chipTapRects.pointerdownTop = Math.round(b.getBoundingClientRect().top);
      }, true);
      document.addEventListener('click', (e) => {
        window.__chipTapRects.clickTop = Math.round(b.getBoundingClientRect().top);
        window.__chipTapRects.clickOnChip = b.contains(e.target);
      }, true);
    });

    await chip.tap();
    await p.locator('[role="dialog"]').waitFor({ state: 'visible', timeout: 5000 }).catch(() => {});
    await p.waitForTimeout(300);

    const tapRects = await p.evaluate(() => window.__chipTapRects);
    check(
      tapRects.clickOnChip === true && tapRects.pointerdownTop === tapRects.clickTop,
      `chip does not jump between pointerdown and click (pointerdown=${tapRects.pointerdownTop}, click=${tapRects.clickTop}, onChip=${tapRects.clickOnChip})`,
    );

    const expanded = await chip.getAttribute('aria-expanded');
    const dialogVisible = await p.locator('[role="dialog"]').isVisible().catch(() => false);
    const items = await p.locator('[role="dialog"] [role="menuitemradio"]').allInnerTexts().catch(() => []);
    check(expanded === 'true', `tapping Auto chip sets aria-expanded=true (got ${expanded})`);
    check(dialogVisible && items.length >= 2, `tapping Auto chip opens bottom sheet with model list (${items.length} items)`);
    await shot(p, '02-mobile-sheet-open');

    if (dialogVisible && items.length >= 2) {
      const targetRow = p.locator('[role="dialog"] [role="menuitemradio"]').nth(1);
      await targetRow.tap();
      await p.locator('[role="dialog"]').waitFor({ state: 'hidden', timeout: 5000 }).catch(() => {});
      const closedExpanded = await chip.getAttribute('aria-expanded');
      const dialogStillVisible = await p.locator('[role="dialog"]').isVisible().catch(() => false);
      const chipLabel = await chip.getAttribute('aria-label');
      check(closedExpanded === 'false' && !dialogStillVisible, `choosing a model closes the bottom sheet (expanded=${closedExpanded}, dialogVisible=${dialogStillVisible})`);
      check(Boolean(chipLabel && chipLabel !== 'Model Auto'), `chip updates after choosing a model (${chipLabel})`);
      await shot(p, '03-mobile-after-choose');
    } else {
      fail('skipped model choice because bottom sheet did not open');
    }

    // Verify #244/#3565/#4094: focusing the textarea hides the greeting (NoeviaMark + h1) on mobile and reclaims vertical space
    const beforeFocus = await p.evaluate(() => {
      const h1 = document.querySelector('h1');
      const mark = h1 && h1.previousElementSibling;
      const comp = document.querySelector('.composer');
      return {
        h1H: h1 ? Math.round(h1.getBoundingClientRect().height) : 0,
        markH: mark ? Math.round(mark.getBoundingClientRect().height) : 0,
        compTop: comp ? Math.round(comp.getBoundingClientRect().top) : 0,
      };
    });
    await p.locator('textarea').tap();
    await p.waitForTimeout(200);
    const afterFocus = await p.evaluate(() => {
      const h1 = document.querySelector('h1');
      const mark = h1 && h1.previousElementSibling;
      const greet = h1 && h1.closest('.greet');
      const comp = document.querySelector('.composer');
      const h1R = h1 ? h1.getBoundingClientRect() : null;
      const markR = mark ? mark.getBoundingClientRect() : null;
      return {
        greetHidden: Boolean(greet && getComputedStyle(greet).display === 'none'),
        h1Hidden: Boolean(h1R && h1R.width === 0 && h1R.height === 0),
        markHidden: Boolean(markR && markR.width === 0 && markR.height === 0),
        compTop: comp ? Math.round(comp.getBoundingClientRect().top) : 0,
      };
    });
    const greetingCollapsedOnTextarea = Boolean(
      beforeFocus.h1H > 0
      && beforeFocus.markH > 0
      && afterFocus.greetHidden
      && afterFocus.h1Hidden
      && afterFocus.markHidden
      && afterFocus.compTop < beforeFocus.compTop,
    );
    check(
      greetingCollapsedOnTextarea,
      `focusing textarea still hides NoeviaMark and h1 on mobile (#244) (before h1=${beforeFocus.h1H}px mark=${beforeFocus.markH}px compTop=${beforeFocus.compTop}; after greetHidden=${afterFocus.greetHidden} h1Hidden=${afterFocus.h1Hidden} markHidden=${afterFocus.markHidden} compTop=${afterFocus.compTop})`,
    );

    // Also verify tapping the chip after focusing the textarea
    await chip.tap();
    await p.locator('[role="dialog"]').waitFor({ state: 'visible', timeout: 5000 }).catch(() => {});
    const expandedAfterFocus = await chip.getAttribute('aria-expanded');
    const dialogAfterFocus = await p.locator('[role="dialog"]').isVisible().catch(() => false);
    check(expandedAfterFocus === 'true' && dialogAfterFocus, 'tapping model chip after focusing textarea also opens the bottom sheet');
    if (dialogAfterFocus) {
      await p.keyboard.press('Escape');
      await p.locator('[role="dialog"]').waitFor({ state: 'hidden', timeout: 5000 }).catch(() => {});
    }

    check(pageErrors.length === 0, `no pageerrors (${pageErrors.join(' | ') || 'none'})`);
  } catch (e) {
    fail(`playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2 mobile model picker: all checks passed');
  process.exit(failed ? 1 : 0);
})();
