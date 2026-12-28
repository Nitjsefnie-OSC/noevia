#!/usr/bin/env node
// #3992 Playwright QA + polish screenshot capture for Tools sheet (normal + account-blocked),
// refused webOff card, and turn footer across all 5 binding viewports:
// 1280x720, 1440x900, 390x844, 568x320, 820x1180 touch.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const BASELINE = process.env.QA_BASELINE === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));

const VIEWPORTS = [
  { tag: '1280x720', opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' } },
  { tag: '1440x900', opts: { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' } },
  { tag: '390x844', opts: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { tag: '568x320', opts: { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { tag: '820x1180-touch', opts: { viewport: { width: 820, height: 1180 }, hasTouch: true, colorScheme: 'dark' } },
];

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-member');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
}

async function shot(p, name) {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
}

async function runOne(browser, { tag, opts }) {
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  const tap = (loc) => (opts.hasTouch ? loc.tap() : loc.click());

  let blockWeb = false;
  await p.route('**/api/toolboxes/permitted*', async (route) => {
    const resp = await route.fetch();
    if (!blockWeb) return route.fulfill({ response: resp });
    const data = await resp.json();
    const boxes = (data.boxes || []).map((b) =>
      b.id === 'web-search'
        ? { ...b, state: 'unavailable', reasonCode: 'blocked', blockedTools: ['tavily_search', 'tavily_extract'] }
        : b
    );
    return route.fulfill({
      status: resp.status(),
      headers: { ...resp.headers(), 'content-type': 'application/json' },
      body: JSON.stringify({ ...data, boxes }),
    });
  });

  try {
    await p.goto(`${BASE}/ui-v2.html#/chat/qa-p1`);
    await signIn(p);
    await p.goto(`${BASE}/ui-v2.html#/chat/qa-p1`);
    await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });

    // 1. Open Tools sheet (normal)
    await tap(p.locator('.composer button[data-control="tools"]'));
    const sheet = p.locator('[data-tools-sheet]');
    await sheet.waitFor({ state: 'visible', timeout: 10000 });
    await sheet.locator('[role="radiogroup"][aria-label="Web search"]').waitFor({ state: 'visible', timeout: 10000 });
    await p.waitForTimeout(400);
    const sheetMetrics = await sheet.evaluate((el) => {
      const r = el.getBoundingClientRect();
      const radios = [...el.querySelectorAll('[role="radio"]')].map((b) => {
        const br = b.getBoundingClientRect();
        return { choice: b.getAttribute('data-choice'), w: Math.round(br.width), h: Math.round(br.height) };
      });
      const row = el.querySelector('[role="radiogroup"]')?.parentElement;
      const rowOverflow = row ? row.scrollWidth > row.clientWidth + 1 : false;
      return {
        overflow: el.scrollWidth > el.clientWidth + 1,
        rowOverflow,
        sheetW: Math.round(r.width),
        sheetH: Math.round(r.height),
        top: Math.round(r.top),
        bottom: Math.round(r.bottom),
        vpH: window.innerHeight,
        vpW: window.innerWidth,
        radios,
      };
    });
    console.log(`METRICS:${tag}:tools-sheet:${JSON.stringify(sheetMetrics)}`);
    check(!sheetMetrics.overflow, `${tag}: Tools sheet has no horizontal overflow`);
    const bodyOverflow = await p.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);
    check(!bodyOverflow, `${tag}: page has no horizontal overflow with Tools sheet open`);
    await shot(p, `${tag}-tools-sheet`);

    // 2. Pin Web search Off, send web343 message -> verify refused card + expanded Tools-sheet hint (no "Web chip")
    await tap(sheet.locator('[role="radiogroup"][aria-label="Web search"] [data-choice="off"]'));
    await p.keyboard.press('Escape');
    await sheet.waitFor({ state: 'detached', timeout: 5000 }).catch(() => undefined);
    await p.waitForTimeout(450);
    const replies = await p.locator('[data-role="assistant"]').count();
    await p.locator('textarea[aria-label="Message"]').fill(`QA web343 ${tag}`);
    await tap(p.locator('button[aria-label="Send"]:not([disabled])'));
    await p.locator('[data-role="assistant"]', { hasText: 'Web search is off' }).last().waitFor({ state: 'visible', timeout: 15000 });
    // The new reply, finished: the chat can hold an older one with the same words.
    await p.waitForFunction((n) => { const all = document.querySelectorAll('[data-role="assistant"]'); return all.length > n && !all[all.length - 1].dataset.streaming; }, replies, { timeout: 15000 });
    const steps = p.locator('[data-live-steps="over"] [data-steps-toggle]').last();
    if ((await steps.getAttribute('aria-expanded')) !== 'true') await tap(steps);
    await p.waitForTimeout(600);
    const card = p.locator('[data-steps-list] li[data-step-call="tavily_search"]').last();
    await card.waitFor({ state: 'visible', timeout: 10000 });
    const cardBtn = card.locator('button').first();
    await cardBtn.scrollIntoViewIfNeeded();
    await cardBtn.click();
    await card.locator('pre').last().waitFor({ state: 'visible', timeout: 10000 });
    const cardText = await card.innerText();
    const cardMetrics = await card.evaluate((el) => {
      const hint = el.querySelector('[data-web-off-hint]');
      const pre = [...el.querySelectorAll('pre')].pop();
      return {
        overflow: el.scrollWidth > el.clientWidth + 1,
        hasHint: !!hint,
        hintText: hint ? hint.textContent : null,
        hintH: hint ? Math.round(hint.getBoundingClientRect().height) : 0,
        preOverflow: pre ? pre.scrollWidth > pre.clientWidth + 1 : false,
      };
    });
    console.log(`METRICS:${tag}:refused-card:${JSON.stringify(cardMetrics)}`);
    if (!BASELINE) {
      check(!/web\s*chip/i.test(cardText), `${tag}: refused card never mentions removed Web chip`);
      check(cardMetrics.hasHint, `${tag}: refused card shows Tools-sheet hint`);
    }
    await shot(p, `${tag}-refused-card`);

    // 3. Send review-events message -> verify footer scope rendering cleanly with no overflow
    await p.locator('textarea[aria-label="Message"]').fill(`QA review-events ${tag}`);
    await tap(p.locator('button[aria-label="Send"]:not([disabled])'));
    const scope = p.locator('[data-testid="tool-scope"]').last();
    await scope.waitFor({ state: 'visible', timeout: 15000 });
    const scopeText = await scope.innerText();
    const scopeMetrics = await scope.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return {
        text: el.textContent,
        overflow: el.scrollWidth > el.clientWidth + 1,
        w: Math.round(r.width),
        h: Math.round(r.height),
      };
    });
    console.log(`METRICS:${tag}:footer-scope:${JSON.stringify(scopeMetrics)}`);
    check(scopeText.length > 0, `${tag}: footer tool-scope visible (${scopeText})`);
    check(!scopeMetrics.overflow, `${tag}: footer tool-scope has no horizontal overflow`);
    await shot(p, `${tag}-footer-scope`);

    // 4. Reload with account web-search blocked -> Tools sheet disables Web search + shows note
    blockWeb = true;
    await p.reload();
    await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
    await tap(p.locator('.composer button[data-control="tools"]'));
    await sheet.waitFor({ state: 'visible', timeout: 10000 });
    await p.waitForTimeout(450);
    const blockedMetrics = await sheet.evaluate((el) => {
      const note = el.querySelector('[data-web-blocked-note]');
      const rg = el.querySelector('[role="radiogroup"][aria-label="Web search"]');
      const onBtn = el.querySelector('[role="radiogroup"][aria-label="Web search"] [data-choice="on"]');
      return {
        overflow: el.scrollWidth > el.clientWidth + 1,
        rgDisabled: rg ? rg.getAttribute('aria-disabled') : null,
        onDisabled: onBtn ? onBtn.hasAttribute('disabled') : false,
        hasNote: !!note,
        noteText: note ? note.textContent : null,
      };
    });
    console.log(`METRICS:${tag}:tools-sheet-blocked:${JSON.stringify(blockedMetrics)}`);
    if (!BASELINE) {
      check(blockedMetrics.onDisabled && blockedMetrics.hasNote, `${tag}: blocked web-search disables control and shows note`);
    }
    await shot(p, `${tag}-tools-sheet-blocked`);

    check(errors.length === 0, `${tag}: zero page errors${errors.length ? `: ${errors.join('; ')}` : ''}`);
  } finally {
    await ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_WEB_OFF_REFUSE: '1' },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const vp of VIEWPORTS) await runOne(browser, vp);
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS (0 failed)');
  process.exit(failed ? 1 : 0);
})();
