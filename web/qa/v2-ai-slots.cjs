#!/usr/bin/env node
// Playwright verification + screenshots for the "Who answers what" slot editor (plan 2026-12-03-9slot-autorouter) at 1280x800 and 390x844 (touch), light
// and dark: edit, save, conflict (an edit "elsewhere" via POST /api/qa-slots-bump), reset, device_unavailable with Save anyway (?force=1), a damaged
// slots file (POST /api/qa-slots-damage, then Reset all), device_conflict (POST /api/qa-slots-conflict: two always-loaded slots on one card, noevia-rs#890)
// as one notice per row with no Save anyway, and the member's read-only list with a row whose answeredBy is null and the clashing rows unavailable. Runs the stub with
// QA_SLOTS=1, which follows the real routes (noevia-rs#882).
//   npm run build && QA_SHOTS=<dir> node qa/v2-ai-slots.cjs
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

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name, fullPage = false) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage });
  console.log(`SHOT: ${name}.png`);
};
const api = (p, method = 'POST') => fetch(`${BASE}${p}`, { method, headers: { 'content-type': 'application/json' }, body: '{}' });

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p, username) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

async function newPage(browser, opts, username) {
  await api('/api/auth/logout');
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  p.on('pageerror', (e) => fail(`page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, username);
  return { ctx, p };
}

async function runViewport(browser, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const touch = !!opts.hasTouch;
  const tap = (loc) => (touch ? loc.tap() : loc.click());
  // Touch targets on the phone: every control in the editor is at least 44 px tall. Switches keep their 24 px track and grow the hit area
  // with phone:tap (::after), which the box does not show, so they are left out here (pinned by tests/client/v2-touch-targets-230.test.cjs).
  const touchTargets = async (p, what) => {
    if (!touch) return;
    const small = await p.locator('[data-slots-editor] button:not([role="switch"]):visible, [data-slots-editor] select:visible, [data-slots-editor] summary:visible').evaluateAll((els) => els.filter((e) => e.getBoundingClientRect().height < 43.5).map((e) => e.outerHTML.slice(0, 80)));
    check(small.length === 0, `${tag}: ${what}: controls are 44 px tall on the phone (${small.join(' | ')})`);
  };

  // ── Administrator: edit, save, conflict, reset ──
  {
    const { ctx, p } = await newPage(browser, opts, 'qa-v2');
    await p.goto(`${BASE}/ui-v2.html#/ai/who`);
    await p.locator('[data-slot-row]').nth(8).waitFor({ state: 'attached', timeout: 15000 });
    check(await p.locator('[data-slot-row]').count() === 9, `${tag}: nine slot rows`);
    check(await p.locator('[data-slots-not-routing]').isVisible(), `${tag}: "Not used for chat yet" banner`);
    await p.locator('[data-slot-row="code_rag"] [data-slot-placement]').waitFor({ timeout: 15000 });
    check((await p.locator('[data-slot-row="code_rag"] [data-slot-placement]').textContent()) === 'GPU0 · PCIe 5 x8', `${tag}: placement badge is the server's text`);
    check(await p.locator('[data-slot-row="system_one"] [data-slot-problem="device_unavailable"]').isVisible(), `${tag}: problem shown in plain words (no npu lane yet)`);
    check(await p.locator('[data-slot-row="creative"] [data-slot-problem="provider_missing"]').isVisible(), `${tag}: a gone provider shows as a problem`);
    await shot(p, `who-${tag}`);
    await shot(p, `who-full-${tag}`, true);
    // The stored placement problem (one notice, no Save anyway) and another problem in its own box, for comparison.
    await p.locator('[data-slot-row="system_one"]').scrollIntoViewIfNeeded();
    await shot(p, `device-unavailable-stored-${tag}`);
    await p.locator('[data-slot-row="creative"]').scrollIntoViewIfNeeded();
    // noevia-rs#902: a gone provider comes back with no ids; one notice with its way out, not a never-configured row.
    check(await p.locator('[data-slot-row="creative"] [data-slot-provider-missing]').count() === 1, `${tag}: one provider-missing notice`);
    check(await p.locator('[data-slot-row="creative"] [data-slot-problems]').count() === 0, `${tag}: provider_missing is not repeated in the problems box`);
    await tap(p.locator('[data-slot-choose-provider="creative"]'));
    await p.locator('[data-slot-provider="creative"]:focus').waitFor({ timeout: 5000 });
    await shot(p, `provider-missing-${tag}`);

    // Edit + Advanced.
    await p.locator('[data-slot-model="code_rag"]').selectOption('model-b');
    check(await p.locator('[data-slot-save="code_rag"]').isVisible(), `${tag}: Save appears after an edit`);
    await tap(p.locator('[data-slot-row="creative"] [data-slot-advanced] summary'));
    await p.locator('[data-slot-row="creative"] [data-slot-ttl]').waitFor({ state: 'visible' });
    await p.locator('[data-slot-row="creative"]').scrollIntoViewIfNeeded();
    await shot(p, `advanced-${tag}`);
    await p.locator('[data-slot-row="code_rag"]').scrollIntoViewIfNeeded();
    await shot(p, `edit-${tag}`);

    // Save.
    await tap(p.locator('[data-slot-save="code_rag"]'));
    await p.locator('[data-slot-save="code_rag"]').waitFor({ state: 'detached', timeout: 10000 });
    check(await p.locator('[data-slot-row="code_rag"] [data-slot-reset]').isVisible(), `${tag}: saved slot shows Reset`);
    await shot(p, `saved-${tag}`);

    // Conflict: someone else saves first; this page's save is refused and never re-sent.
    await p.locator('[data-slot-model="code_rag"]').selectOption('model-a');
    await api('/api/qa-slots-bump');
    await tap(p.locator('[data-slot-save="code_rag"]'));
    await p.locator('[data-slots-stale]').waitFor({ state: 'visible', timeout: 10000 });
    check((await p.locator('[data-slot-model="code_rag"]').inputValue()) === 'model-a', `${tag}: the edit stays on screen after the 409`);
    check(await p.locator('[data-slot-save="code_rag"]').isDisabled(), `${tag}: Save locked until reload`);
    await p.locator('[data-slots-stale]').scrollIntoViewIfNeeded();
    await shot(p, `conflict-${tag}`);
    await tap(p.locator('[data-slots-reload]'));
    await p.locator('[data-slots-stale]').waitFor({ state: 'detached', timeout: 10000 });
    check((await p.locator('[data-slot-model="code_rag"]').inputValue()) === 'model-b', `${tag}: reload shows the saved value`);

    // Reset.
    await tap(p.locator('[data-slot-reset="code_rag"]'));
    await p.locator('[data-slot-reset="code_rag"]').waitFor({ state: 'detached', timeout: 10000 });
    check((await p.locator('[data-slot-model="code_rag"]').inputValue()) === 'model-c', `${tag}: reset returns to the seed`);
    await p.locator('[data-slot-row="code_rag"]').scrollIntoViewIfNeeded();
    await shot(p, `reset-${tag}`);

    await touchTargets(p, 'editor');

    // device_unavailable (W3): Quick decisions sits on the npu lane the engine does not offer, so any change is refused; Save anyway keeps it.
    const pickers = await p.locator('[data-slot-model="system_one"] option').evaluateAll((os) => os.map((o) => o.value).filter(Boolean));
    check(pickers.includes('model-decide') && pickers.includes('model-a') && !pickers.includes('model-draft') && !pickers.includes('model-image'), `${tag}: Quick decisions offers chat and decision models only (${pickers.join(', ')})`);
    await p.locator('[data-slot-model="system_one"]').selectOption('model-a');
    await tap(p.locator('[data-slot-save="system_one"]'));
    // The stored placement problem already shows the notice; the refusal adds Save anyway to it.
    await p.locator('[data-slot-unavailable="system_one"] [data-slot-force="system_one"]').waitFor({ state: 'visible', timeout: 10000 });
    const notice = p.locator('[data-slot-unavailable="system_one"]');
    check((await notice.textContent()).includes('does not offer that placement right now, so chat skips this slot'), `${tag}: device_unavailable in plain words`);
    check((await p.locator('[data-slot-row="system_one"] [data-slot-error], [data-slot-row="system_one"] [data-slot-problems]').count()) === 0 && (await notice.locator('[data-slot-choose-lane], [data-slot-force]').count()) === 2, `${tag}: one notice holds both choices, no second message`);
    await p.locator('[data-slot-row="system_one"]').scrollIntoViewIfNeeded();
    await shot(p, `device-unavailable-${tag}`);
    await touchTargets(p, 'device_unavailable');
    await tap(p.locator('[data-slot-choose-lane="system_one"]'));
    check(await p.locator('[data-slot-pin="system_one"]').isVisible(), `${tag}: "Choose where it runs" opens the Runs on choice`);
    await tap(p.locator('[data-slot-force="system_one"]'));
    // The choices go as soon as the save starts; the stored row (Reset) shows once the server has kept it.
    const kept = await p.locator('[data-slot-reset="system_one"]').waitFor({ state: 'visible', timeout: 10000 }).then(() => true, () => false);
    check(kept && (await p.locator('[data-slot-error="system_one"]').count()) === 0, `${tag}: Save anyway stores the change`);

    // A tool slot offers only its own kind (W2).
    await p.locator('[data-slot-provider="image_gen"]').selectOption('qa-prov-default');
    const images = await p.locator('[data-slot-model="image_gen"] option').evaluateAll((os) => os.map((o) => o.value).filter(Boolean));
    check(images.length === 1 && images[0] === 'model-image', `${tag}: Images offers image models only (${images.join(', ')})`);
    await p.locator('[data-slot-provider="image_gen"]').selectOption('');

    // slots_damaged (W4): the stored file cannot be read; Reset all (confirmed) puts every slot back to its default.
    await api('/api/qa-slots-damage');
    await p.reload();
    await p.locator('[data-slots-damaged]').waitFor({ state: 'visible', timeout: 15000 });
    check((await p.locator('[data-slots-damaged]').textContent()).includes('Reset all restores the defaults'), `${tag}: slots_damaged names Reset all`);
    check(await p.locator('[data-slot-row]').count() === 0, `${tag}: nothing can be edited while damaged`);
    await shot(p, `damaged-${tag}`);
    await touchTargets(p, 'damaged');
    await tap(p.locator('[data-slots-reset-all]'));
    await tap(p.locator('[data-slots-reset-all-confirm]'));
    await p.locator('[data-slot-row]').nth(8).waitFor({ state: 'attached', timeout: 15000 });
    check(await p.locator('[data-slots-damaged]').count() === 0, `${tag}: Reset all clears the damaged notice`);
    check(await p.locator('[data-slot-reset]').count() === 0, `${tag}: every slot is back to its default`);

    // device_conflict (noevia-rs#890): Code and documents lands on Everyday answers' card without a slot write, so both rows read the problem on the
    // next read. Wait on the conflict notice, which only exists after the change (nothing on the page has it before).
    check(await p.locator('[data-slot-conflict]').count() === 0, `${tag}: no conflict before`);
    await api('/api/qa-slots-conflict');
    await p.reload();
    await p.locator('[data-slot-conflict="code_rag"]').waitFor({ state: 'visible', timeout: 15000 });
    for (const slot of ['fast_worker', 'code_rag']) {
      const row = p.locator(`[data-slot-row="${slot}"]`);
      const conflict = row.locator(`[data-slot-conflict="${slot}"]`);
      check(await conflict.count() === 1 && (await conflict.textContent()).includes('Another slot already uses that placement, so chat skips this slot'), `${tag}: ${slot}: device_conflict in plain words`);
      check(await conflict.locator(`[data-slot-choose-lane="${slot}"]`).count() === 1 && await row.locator('[data-slot-force]').count() === 0, `${tag}: ${slot}: "Choose where it runs", no Save anyway`);
      check(await row.locator('[data-slot-problems], [data-slot-error], [data-slot-unavailable]').count() === 0, `${tag}: ${slot}: one notice, no second message`);
    }
    await p.locator('[data-slot-row="code_rag"]').scrollIntoViewIfNeeded();
    await shot(p, `device-conflict-${tag}`);
    await touchTargets(p, 'device_conflict');
    await tap(p.locator('[data-slot-choose-lane="code_rag"]'));
    check(await p.locator('[data-slot-pin="code_rag"]').isVisible() && await p.locator('[data-slot-pin="code_rag"]').evaluate((e) => e === document.activeElement), `${tag}: "Choose where it runs" opens and focuses the Runs on choice`);
    await ctx.close();
  }

  // ── Member: read-only list on Engine > Connections ──
  {
    const { ctx, p } = await newPage(browser, opts, 'qa-member');
    await p.goto(`${BASE}/ui-v2.html#/engine/connections`);
    await p.locator('[data-slot-member-row]').nth(8).waitFor({ state: 'attached', timeout: 15000 });
    check(await p.locator('[data-slot-member-row]').count() === 9, `${tag}: member sees nine rows`);
    check(await p.locator('[data-slots-member] select, [data-slots-member] input, [data-slots-member] button').count() === 0, `${tag}: member list is read only`);
    await p.locator('[data-slots-member]').scrollIntoViewIfNeeded();
    await shot(p, `member-${tag}`);
    // W1: the Writing slot's provider is gone, so the server sends answeredBy null; the row says so instead of crashing the list.
    const gone = p.locator('[data-slot-member-row="creative"]');
    check((await gone.locator('[data-slot-answer="unavailable"]').textContent()) === 'Not available to you', `${tag}: answeredBy null reads "Not available to you"`);
    await gone.scrollIntoViewIfNeeded();
    await shot(p, `member-null-${tag}`);
    // The clashing rows: members get no problem codes, only the state, which reads Unavailable (routing skips them).
    const clash = p.locator('[data-slot-member-row="code_rag"] [data-slot-state="unavailable"]');
    await clash.waitFor({ state: 'visible', timeout: 15000 });
    check((await clash.textContent()).includes('Unavailable') && await p.locator('[data-slot-member-row="fast_worker"] [data-slot-state="unavailable"]').count() === 1, `${tag}: member sees the clashing rows as Unavailable`);
    check(!/device_conflict/.test(await p.locator('[data-slots-member]').textContent()), `${tag}: member list shows no raw code`);
    await p.locator('[data-slot-member-row="code_rag"]').scrollIntoViewIfNeeded();
    await shot(p, `member-conflict-${tag}`);
    await ctx.close();
  }

  // ── Administrator: put the conflict right (Reset Code and documents), so the next viewport starts from the defaults ──
  {
    const { ctx, p } = await newPage(browser, opts, 'qa-v2');
    await p.goto(`${BASE}/ui-v2.html#/ai/who`);
    await p.locator('[data-slot-reset="code_rag"]').waitFor({ state: 'visible', timeout: 15000 });
    await tap(p.locator('[data-slot-reset="code_rag"]'));
    await p.locator('[data-slot-conflict="code_rag"]').waitFor({ state: 'detached', timeout: 10000 });
    check(await p.locator('[data-slot-conflict]').count() === 0, `${tag}: moving one slot clears the conflict on both rows`);
    await ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_SLOTS: '1' },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const colorScheme of ['light', 'dark']) {
      await runViewport(browser, { viewport: { width: 1280, height: 800 }, colorScheme });
      await runViewport(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme });
    }
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
