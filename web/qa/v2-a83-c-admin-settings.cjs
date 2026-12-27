#!/usr/bin/env node
// Playwright browser suite + screenshots for A83 Piece C: Settings admin controls
// (10 read-only embedding model, 11 search reranker, 12 Decision service, 15 allowed routing modes).
// Covers both read-only embedding sentences (shared with Diary vs generic read-only), answering vs
// not-answering + Refresh, reranker clean initial state & save/reset, decision machine-locked &
// credential/private-network checks, allowed routing modes with accurate Local copy & both fallback
// states (Cloud -> Local and Local disallowed -> no radio checked + plain sentence), light/dark/
// True Black, German locale, 1280 / 393 / 320 px, 44px touch targets, zero overflow, member isolation.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
let passed = 0;
const check = (ok, m) => {
  if (ok) passed++;
  else failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`);
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signInAs(p, username = 'qa-v2', themeChoice = 'dark', trueBlack = true) {
  await p.goto(BASE + '/');
  await p.evaluate(async ({ u, theme, oled }) => {
    localStorage.setItem('noevia.v2.theme', JSON.stringify(theme));
    const apRaw = localStorage.getItem('noevia.v2.appearance');
    const ap = apRaw ? JSON.parse(apRaw) : {};
    ap.trueBlack = oled;
    localStorage.setItem('noevia.v2.appearance', JSON.stringify(ap));
    const r = await fetch('/api/auth/login/password', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ username: u, password: 'qa-v2-password' }),
    });
    if (!r.ok) throw new Error(`login failed ${r.status}`);
  }, { u: username, theme: themeChoice, oled: trueBlack });
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.waitForTimeout(800);
}

async function shot(target, name) {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, name);
  await target.screenshot({ path: file });
  console.log(`SHOT: ${name}`);
}

async function checkNoOverflow(p, tag) {
  const { sw, iw } = await p.evaluate(() => ({ sw: document.documentElement.scrollWidth, iw: window.innerWidth }));
  check(sw <= iw + 1, `${tag}: no sideways scrolling (scrollWidth=${sw} <= innerWidth=${iw})`);
}

async function checkTouchTargets(p, containerSel, tag) {
  const small = await p.evaluate((sel) => {
    const root = document.querySelector(sel);
    if (!root) return ['missing container'];
    const bad = [];
    for (const el of root.querySelectorAll('button, select, input[type="url"], input[type="number"]')) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 && r.height === 0) continue;
      if (el.getAttribute('role') === 'switch') {
        const row = el.closest('div');
        const rr = row ? row.getBoundingClientRect() : r;
        if (rr.height < 43.5) bad.push(`switch-row:${Math.round(rr.height)}px`);
      } else if (r.height < 43.5) {
        bad.push(`${el.tagName}:${(el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 24)}=${Math.round(r.height)}px`);
      }
    }
    return bad;
  }, containerSel);
  check(small.length === 0, `${tag}: touch targets >= 44px (${small.length ? small.join(', ') : 'all ok'})`);
}

async function openMobileEngine(p) {
  await p.goto(BASE + '/#/settings/accounts-ai');
  await p.waitForTimeout(700);
  const toggle = p.locator('[data-section-toggle="engine"]');
  await toggle.waitFor({ state: 'visible', timeout: 10000 });
  const expanded = await toggle.getAttribute('aria-expanded');
  if (expanded !== 'true') { await toggle.click(); await p.waitForTimeout(600); }
}

async function scrollCardIntoView(p, selector) {
  await p.locator(selector).evaluate((el) => {
    const target = el.closest('section') || el;
    target.scrollIntoView({ behavior: 'instant', block: 'start' });
  });
  await p.waitForTimeout(300);
}

async function qaPost(p, payload) {
  await p.evaluate((body) => fetch('/api/qa-a83c', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  }), payload);
}

async function runMain(browser) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_A83C: '1', QA_ROUTING_ALLOWED: 'local,hybrid' },
    stdio: 'ignore',
  });
  try {
    await waitUp();

    // 1. Member sees NONE of 10, 11, 12, 15
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await signInAs(p, 'qa-member', 'dark', true);
      await p.goto(BASE + '/#/settings/engine#all');
      await p.waitForTimeout(900);
      check((await p.locator('[data-admin-embedding]').count()) === 0, 'member: no embedding admin');
      check((await p.locator('[data-admin-reranker]').count()) === 0, 'member: no reranker admin');
      check((await p.locator('[data-admin-decision]').count()) === 0, 'member: no decision admin');
      await p.goto(BASE + '/#/settings/privacy');
      await p.waitForTimeout(600);
      check((await p.locator('[data-admin-routing-allowed]').count()) === 0, 'member: no allowed routing modes');
      check(errors.length === 0, `member: no page errors (${errors.join(' | ')})`);
      await ctx.close();
    }

    // 2. Admin full interactive flow (True Black OLED dark 1280)
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await signInAs(p, 'qa-v2', 'dark', true);
      await qaPost(p, { reset: true, managed: true });
      await p.goto(BASE + '/#/settings/engine#all');
      await p.locator('[data-admin-embedding]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-reranker]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-decision]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-embedding]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(400);

      await checkNoOverflow(p, 'admin-engine-trueblack-1280');
      await checkTouchTargets(p, '[data-admin-embedding]', 'embedding-touch');
      await checkTouchTargets(p, '[data-admin-reranker]', 'reranker-touch');
      await checkTouchTargets(p, '[data-admin-decision]', 'decision-touch');

      // Verify True Black stays pure black
      const oledCheck = await p.evaluate(() => ({
        hasOled: document.documentElement.hasAttribute('data-oled'),
        bodyBg: getComputedStyle(document.body).backgroundColor,
      }));
      check(oledCheck.hasOled && oledCheck.bodyBg === 'rgb(0, 0, 0)', `true-black: stays pure black (data-oled=${oledCheck.hasOled}, bg=${oledCheck.bodyBg})`);

      // (10a) Read-only embedding when server confirms Diary uses the same address
      const sharedNote = (await p.locator('[data-embedding-readonly-note]').textContent()).trim();
      check(sharedNote === "Your Diary searches with this model too, so it can't be changed here.", `10a: Diary-shared sentence shown (${sharedNote})`);
      check((await p.locator('[data-admin-embedding] select').count()) === 0, '10a: zero embedding pickers');
      check((await p.locator('[data-admin-embedding] button').count()) === 1, '10a: Refresh is the sole button');
      check(/Answering/i.test(await p.locator('[data-embedding-state]').textContent()), '10a: Answering badge shown');
      await shot(p, 'a83c-embed-shared-trueblack-1280.png');

      // (10b) Read-only embedding when Diary is not configured & service not answering -> generic sentence, never claims Diary
      await qaPost(p, { managed: false, baseUrl: 'http://embed-ext.example:8080/v1', diaryNotConfigured: true });
      await p.locator('[data-embedding-refresh]').click();
      await p.waitForTimeout(350);
      const genericNote = (await p.locator('[data-embedding-readonly-note]').textContent()).trim();
      check(genericNote === "It can't be changed here yet.", `10b: generic read-only sentence when Diary notConfigured (${genericNote})`);
      check((await p.locator('[data-admin-embedding] select').count()) === 0, '10b: external address is also read-only');
      check((await p.locator('[data-admin-embedding] button').count()) === 1, '10b: Refresh is sole button on external address too');
      await shot(p, 'a83c-embed-readonly-dark-1280.png');

      // (10c) Stale service shows Not answering on Refresh
      await qaPost(p, { managed: true, serviceStale: true, diaryBaseUrl: 'http://embed-shared.example:8080/v1' });
      await p.locator('[data-embedding-refresh]').click();
      await p.waitForTimeout(350);
      check(/Not answering/i.test(await p.locator('[data-embedding-state]').textContent()), '10c: stale service reports Not answering');
      await qaPost(p, { serviceStale: false });

      // (11) Reranker flow: Save disabled on load when choice: null; enable, pick model, save, reset
      await p.locator('[data-admin-reranker]').scrollIntoViewIfNeeded();
      check(await p.locator('[data-reranker-save]').isDisabled(), '11: Save disabled on initial load when choice is null');
      await p.locator('[data-reranker-switch]').click();
      await p.locator('[data-reranker-select]').selectOption('llamacpp:Synthetic-BGE-Reranker');
      await p.locator('[data-reranker-save]').click();
      await p.locator('[data-reranker-reset]').waitFor({ state: 'visible', timeout: 5000 });
      check(true, '11: reranker saved and reset button appeared');
      await p.locator('[data-reranker-reset]').click();
      await p.locator('[role="alertdialog"] button').last().click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 5000 });
      await p.waitForTimeout(400);
      check((await p.locator('[data-reranker-reset]').count()) === 0, '11: reranker reset hides reset button');

      // (12a) Decision service: block credentials, test unreachable, test valid, save, reset
      await p.locator('[data-admin-decision]').scrollIntoViewIfNeeded();
      await p.locator('[data-decision-url]').fill('http://admin:topsecret@decision-alt.example:8040');
      await p.locator('[data-decision-test]').click();
      await p.waitForTimeout(300);
      const credMsg = await p.locator('[data-decision-feedback]').textContent();
      check(!/topsecret|admin:/.test(credMsg), `12a: credential URL never echoed (${credMsg})`);
      await p.locator('[data-decision-url]').fill('http://decision-alt.example:9999');
      await p.locator('[data-decision-test]').click();
      await p.waitForTimeout(400);
      check(/could not be reached|not ready/i.test(await p.locator('[data-decision-feedback]').textContent()), '12a: 502 test shows plain not-ready sentence');
      await p.locator('[data-decision-url]').fill('http://decision-alt.example:8040');
      await p.locator('[data-decision-timeout]').fill('900');
      await p.locator('[data-decision-test]').click();
      await p.waitForTimeout(400);
      check(/ready/i.test(await p.locator('[data-decision-feedback]').textContent()), '12a: valid test reports ready');
      await p.locator('[data-decision-save]').click();
      await p.locator('[data-decision-reset]').waitFor({ state: 'visible', timeout: 5000 });
      check((await p.locator('[data-decision-url]').inputValue()) === 'http://decision-alt.example:8040', '12a: saved URL matches server return');
      await p.locator('[data-decision-reset]').click();
      await p.locator('[role="alertdialog"] button').last().click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 5000 });
      await p.waitForTimeout(400);
      check((await p.locator('[data-decision-url]').inputValue()) === 'http://127.0.0.1:8040', '12a: reset restores server default URL');

      // (12b) Decision service when source === 'machine': address shown, disabled/read-only, one sentence why
      await qaPost(p, { decisionMachineUrl: 'http://decision-machine.example:8040' });
      await p.reload({ waitUntil: 'domcontentloaded' });
      await p.goto(BASE + '/#/settings/engine#all');
      await p.locator('[data-admin-decision]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-decision]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(300);
      check(await p.locator('[data-decision-url]').isDisabled(), '12b: machine-supplied decision URL is disabled (not editable)');
      check((await p.locator('[data-decision-url]').inputValue()) === 'http://decision-machine.example:8040', '12b: machine-supplied decision URL shown');
      check((await p.locator('[data-decision-machine-note]').count()) === 1, '12b: machine-supplied explanation shown');
      await shot(p, 'a83c-decision-machine-dark-1280.png');
      await qaPost(p, { decisionMachineUrl: null });

      // (15a) Allowed routing modes on Privacy page: accurate Local copy, Cloud -> Local fallback + project qualification
      await qaPost(p, { routingAllowed: ['local', 'hybrid', 'cloud'], routingStoredMode: 'cloud' });
      await p.goto(BASE + '/#/settings/privacy');
      await p.locator('[data-admin-routing-allowed]').waitFor({ state: 'visible', timeout: 10000 });
      await p.locator('[data-admin-routing-allowed]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(300);
      await checkNoOverflow(p, 'admin-privacy-dark-1280');
      await checkTouchTargets(p, '[data-admin-routing-allowed]', 'routing-allowed-touch');
      const localHintText = await p.locator('[data-routing-allowed-mode="local"]').textContent();
      check(localHintText.includes('Auto keeps chats on this server. A cloud model you pick yourself still goes out.'), `15a: Local copy matches policy (${localHintText})`);

      await p.locator('[data-routing-allowed-mode="cloud"] input').click();
      await p.locator('[data-routing-allowed-save]').click();
      await p.locator('[data-routing-fallback]').waitFor({ state: 'visible', timeout: 5000 });
      await p.waitForTimeout(300);
      const localRadioChecked = await p.locator('[role="radiogroup"] [role="radio"]').first().getAttribute('aria-checked');
      check(localRadioChecked === 'true', `15a: disallowing Cloud selects Local (aria-checked=${localRadioChecked})`);
      const fbA = await p.locator('[data-routing-fallback]').textContent();
      check(/Cloud.*Auto uses Local.*Projects with their own allowed setting keep it\./i.test(fbA), `15a: fallback sentence accurate (${fbA})`);
      const dialogText = await p.locator('[role="dialog"]').first().textContent();
      check(/Auto:\s*Local/i.test(dialogText) && !/Auto:\s*Cloud/i.test(dialogText), '15a: Settings sidebar updates to Auto: Local');
      await shot(p, 'a83c-privacy-allowed-dark-1280.png');

      // (15b) Local disallowed (allowed: ['cloud'], storedMode: 'local') -> 0 radios checked + truthful sentence (never self-contradictory)
      await qaPost(p, { routingAllowed: ['cloud'], routingStoredMode: 'local' });
      await p.reload({ waitUntil: 'domcontentloaded' });
      await p.goto(BASE + '/#/settings/privacy');
      await p.locator('[data-routing-fallback]').waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForTimeout(300);
      const checkedCount = await p.locator('[role="radiogroup"]').first().locator('[role="radio"][aria-checked="true"]').count();
      check(checkedCount === 0, `15b: no radio checked when Local disallowed and server falls back to Local (count=${checkedCount})`);
      const fbB = await p.locator('[data-routing-fallback]').textContent();
      check(/No allowed choice is set\. Auto uses Local until you pick one\./.test(fbB), `15b: truthful none-allowed sentence (${fbB})`);
      check(!/Local.*not allowed.*uses Local/i.test(fbB), '15b: never self-contradicts');
      await shot(p, 'a83c-privacy-none-allowed-dark-1280.png');

      // (15c) Re-allowing cloud / turning off local asks confirmation explaining it changes where words are sent
      await qaPost(p, { routingAllowed: ['local', 'hybrid'], routingStoredMode: 'local' });
      await p.reload({ waitUntil: 'domcontentloaded' });
      await p.goto(BASE + '/#/settings/privacy');
      await p.locator('[data-admin-routing-allowed]').waitFor({ state: 'visible', timeout: 10000 });
      await p.locator('[data-routing-allowed-mode="cloud"] input').click();
      await p.locator('[data-routing-allowed-save]').click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'visible', timeout: 5000 });
      const routeDlg = await p.locator('[role="alertdialog"]').textContent();
      check(/changes where words are sent/i.test(routeDlg), '15c: confirmation explains changing where words are sent');
      await shot(p, 'a83c-routing-confirm-dark-1280.png');
      await p.locator('[role="alertdialog"] button').last().click();
      await p.locator('[role="alertdialog"]').waitFor({ state: 'hidden', timeout: 5000 });
      await p.waitForTimeout(400);
      check(/saved/i.test(await p.locator('[data-routing-allowed-feedback]').textContent()), '15c: allowed routing modes saved');

      check(errors.length === 0, `admin-1280: no page errors (${errors.join(' | ')})`);
      await ctx.close();
    }

    // 3. Light theme + Standard dark 1280px checks
    for (const [label, theme, oled] of [['light', 'light', false], ['dark', 'dark', false]]) {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: theme });
      const p = await ctx.newPage();
      await signInAs(p, 'qa-v2', theme, oled);
      await qaPost(p, { reset: true, managed: true });
      await p.goto(BASE + '/#/settings/engine#all');
      await p.locator('[data-admin-embedding]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-decision]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-embedding]').scrollIntoViewIfNeeded();
      await p.waitForTimeout(400);
      await checkNoOverflow(p, `admin-engine-${label}-1280`);
      await shot(p, `a83c-engine-${label}-1280.png`);
      await ctx.close();
    }

    // 4. German locale (longest language) at 393px and 320px
    for (const width of [393, 320]) {
      const ctx = await browser.newContext({ viewport: { width, height: 844 }, colorScheme: 'dark', locale: 'de-DE' });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await signInAs(p, 'qa-v2', 'dark', true);
      await qaPost(p, { reset: true, managed: true });
      await openMobileEngine(p);
      await p.locator('[data-admin-embedding]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('[data-admin-decision]').waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(400);
      await scrollCardIntoView(p, '[data-admin-embedding]');
      const embedTop = await p.locator('[data-admin-embedding]').evaluate((el) => Math.round(el.getBoundingClientRect().top));
      check(embedTop >= 0 && embedTop < 400, `de-${width}: embedding card scrolled into view (top=${embedTop})`);
      const deText = await p.locator('[data-admin-embedding]').textContent();
      check(/Aktives Modell/i.test(deText) && /Tagebuch/i.test(deText), `de-${width}: German read-only embedding & Diary sentence rendered`);
      await checkNoOverflow(p, `de-engine-${width}`);
      await checkTouchTargets(p, '[data-admin-embedding]', `de-embedding-touch-${width}`);
      await checkTouchTargets(p, '[data-admin-reranker]', `de-reranker-touch-${width}`);
      await checkTouchTargets(p, '[data-admin-decision]', `de-decision-touch-${width}`);
      await shot(p, `a83c-engine-de-${width}.png`);

      await scrollCardIntoView(p, '[data-admin-decision]');
      const decTop = await p.locator('[data-admin-decision]').evaluate((el) => Math.round(el.getBoundingClientRect().top));
      check(decTop >= 0 && decTop < 400, `de-${width}: decision card scrolled into view (top=${decTop})`);
      await shot(p, `a83c-decision-de-${width}.png`);

      await p.goto(BASE + '/#/settings/privacy-data');
      await p.locator('[data-admin-routing-allowed]').waitFor({ state: 'visible', timeout: 15000 });
      await scrollCardIntoView(p, '[data-admin-routing-allowed]');
      await checkNoOverflow(p, `de-privacy-${width}`);
      await checkTouchTargets(p, '[data-admin-routing-allowed]', `de-routing-touch-${width}`);
      await shot(p, `a83c-privacy-de-${width}.png`);
      check(errors.length === 0, `de-${width}: no page errors (${errors.join(' | ')})`);
      await ctx.close();
    }
  } finally {
    server.kill();
    await new Promise((r) => setTimeout(r, 300));
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    check(false, `${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await runMain(browser);
  } catch (e) {
    check(false, `playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
  }
  console.log(`v2-a83-c-admin-settings: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
