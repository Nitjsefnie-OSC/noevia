#!/usr/bin/env node
// Playwright verification + screenshots for noevia#2968, #4465 and #4471 on the stub (qa/v2-stub-server.cjs), computer and phone (touch), light and dark.
//   - "keptcard" (QA_DETACH=kept): a reply waits on its approval card and the page reloads. The card is there again. Decline: the saved reply
//     says "you declined", never "interrupted". Nobody answers: it says that time ran out. Approve: the reply goes on.
//   - "/ui form": the person's own message quotes each label.
//   - An agent's proposed change (the server sends none today, so one is put into the feed here): no scroll box, a long one says that it is cut.
// Every wait is on an element that only appears after the change it checks.
//   npm run build && QA_SHOTS=<dir> node qa/v2-chat-cards-a9.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31877);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const BOX = 'textarea[aria-label="Message"]:visible';
const WAITING = 'section[aria-label="Waiting for your answer"]';

async function signIn(p) {
  await p.locator(`button:has-text("Use a password instead"), input[autocomplete^="username"], ${BOX}`).first().waitFor({ timeout: 15000 });
  if (await p.locator(BOX).count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator(`${BOX}, button:has-text("Set up later")`).first().waitFor({ timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.locator(BOX).waitFor({ timeout: 10000 }); }
}

async function run(browser, viewport, theme) {
  const phone = viewport.width < 600;
  const tag = `${viewport.width}-${theme}`;
  const ctx = await browser.newContext({ viewport, hasTouch: phone, isMobile: phone, deviceScaleFactor: phone ? 2 : 1 });
  const p = await ctx.newPage();
  p.on('pageerror', (e) => check(false, `${tag}: page error ${e.message}`));
  const tap = (l) => (phone ? l.tap() : l.click());
  const shot = async (name) => {
    if (!SHOTS) return;
    fs.mkdirSync(SHOTS, { recursive: true });
    await p.waitForTimeout(350); // the card's own short fade
    await p.screenshot({ path: path.join(SHOTS, `${name}-${tag}.png`) });
  };
  const fits = async (what) => check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${tag} ${what}: the page does not scroll sideways`);
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await signIn(p);
  await p.evaluate((v) => localStorage.setItem('noevia.v2.theme', JSON.stringify(v)), theme);

  const send = async (text) => {
    await p.goto(`${BASE}/ui-v2.html#/chat`);
    await p.reload({ waitUntil: 'domcontentloaded' });
    await p.locator(BOX).waitFor({ timeout: 15000 });
    await p.locator(BOX).fill(text);
    for (let i = 0; i < 3; i++) {
      await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
      if (await p.locator('[data-role="user"]', { hasText: text }).first().waitFor({ timeout: 5000 }).then(() => true, () => false)) return;
    }
    throw new Error(`not sent: ${text}`);
  };
  const qa = (body) => fetch(`${BASE}/api/qa-detach`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });

  for (const [how, words] of [['Decline', 'No change was made: you declined Add to a project file.'], ['nobody', 'No change was made: Add to a project file needed your answer, and time ran out.'], ['Approve', 'Oat milk is on the list.']]) {
    await send(`keptcard ${how}: put oat milk on the shopping list`);
    await p.locator('[data-approval="open"]').first().waitFor({ timeout: 15000 });
    await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash));
    if (how === 'Decline') await shot('card-before-reload');
    await p.reload({ waitUntil: 'domcontentloaded' });
    const back = await p.locator(`${WAITING} [data-approval="open"]`).waitFor({ timeout: 12000 }).then(() => true, () => false);
    check(back, `${tag} ${how}: the card is there again after the reload`);
    if (!back) { await shot(`card-missing-${how}`); continue; }
    if (how === 'Decline') { await fits('card after reload'); await shot('card-after-reload'); }
    if (how === 'nobody') await qa({ expireCards: true });
    else await tap(p.locator(WAITING).getByRole('button', { name: how === 'Decline' ? /^(Decline|Deny)$/ : 'Approve', exact: how !== 'Decline' }));
    const said = await p.locator('[data-role="assistant"]', { hasText: words }).last().waitFor({ timeout: 20000 }).then(() => true, () => false);
    check(said, `${tag} ${how}: the reply says "${words}"`);
    const text = await p.locator('main').innerText();
    check(!/interrupted|Stopped/i.test(text), `${tag} ${how}: nothing says interrupted or stopped`);
    check(await p.locator('[data-approval="open"]').count() === 0, `${tag} ${how}: no card is left open`);
    await shot(`card-${how.toLowerCase()}`);
  }

  await send('/ui form');
  const card = p.locator('[data-genui^="ui_"]');
  await card.locator('input[type="text"]').first().waitFor({ timeout: 15000 });
  await card.locator('input[type="text"]').first().fill('Night run');
  await card.getByLabel('Context (K tokens)').fill('32');
  for (const s of await card.locator('select').all()) await s.selectOption({ index: 1 });
  await tap(card.locator('button[type="submit"]'));
  const mine = p.locator('[data-role="user"]', { hasText: 'Night run' });
  await mine.waitFor({ timeout: 15000 });
  check(/^“[^”\n]+”: Night run/m.test(await mine.innerText()), `${tag} form: the label stands in quotes in the person's message`);
  await p.locator('[data-role="assistant"]', { hasText: 'Thanks' }).last().waitFor({ timeout: 15000 });
  await fits('form');
  await shot('form-answer');

  await p.close();
  await ctx.close();
}

/** The two change cards, drawn by the real feed from an answer that carries a change. */
async function changes(browser, viewport, theme) {
  const phone = viewport.width < 600;
  const tag = `${viewport.width}-${theme}`;
  const ctx = await browser.newContext({ viewport, hasTouch: phone, isMobile: phone, deviceScaleFactor: phone ? 2 : 1 });
  const p = await ctx.newPage();
  const short = [{ kind: 'same', text: 'set -eu' }, { kind: 'del', text: 'KEEP_DAYS=30  # the newest good copy always stays, whatever else this script is asked to do' }, { kind: 'add', text: 'KEEP_DAYS=7' }, ...Array.from({ length: 14 }, (_, i) => ({ kind: 'same', text: `copy_folder "synthetic-${i + 1}"` })), { kind: 'add', text: 'remove_older_than "$KEEP_DAYS"' }];
  const long = [...Array.from({ length: 120 }, (_, i) => ({ kind: i % 9 === 4 ? 'add' : 'same', text: `step_${i + 1} --quiet` })), { kind: 'add', text: 'remove_everything' }];
  let given = 0;
  await p.route('**/api/agents/**', async (route) => {
    const res = await route.fetch();
    let body;
    try { body = await res.json(); } catch { return route.fulfill({ response: res }); }
    const items = Array.isArray(body) ? body : body.items || body.feed;
    if (Array.isArray(items)) for (const it of items) if (it?.kind === 'approval' || it?.type === 'approval') { it.diff = given++ % 2 ? { file: 'scripts/long.sh', lines: long } : { file: 'scripts/backup.sh', lines: short }; }
    return route.fulfill({ response: res, json: body });
  });
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await signIn(p);
  await p.evaluate((v) => localStorage.setItem('noevia.v2.theme', JSON.stringify(v)), theme);
  await p.goto(`${BASE}/ui-v2.html#/agents`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  const box = p.locator('[data-approval-diff], pre.diff').first();
  if (!await box.waitFor({ timeout: 15000 }).then(() => true, () => false)) { check(false, `${tag} change: no change card was drawn`); if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `change-missing-${tag}.png`) }); await ctx.close(); return; }
  const hidden = await p.locator('[data-approval-diff], pre.diff').evaluateAll((els) => els.filter((e) => [e, ...e.querySelectorAll('*')].some((x) => x.scrollHeight > x.clientHeight + 1 && /auto|scroll|hidden/.test(getComputedStyle(x).overflowY))).length);
  check(hidden === 0, `${tag} change: no part of it sits in a scroll box`);
  await box.scrollIntoViewIfNeeded();
  if (SHOTS) { await p.waitForTimeout(350); await p.screenshot({ path: path.join(SHOTS, `change-${tag}.png`) }); }
  const more = p.locator('[data-approval-diff] [data-approval-show-all]').first();
  if (await more.count()) {
    await more.scrollIntoViewIfNeeded();
    if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `change-cut-${tag}.png`) });
    check(!(await p.locator('[data-approval-diff="part"]').first().innerText()).includes('remove_everything'), `${tag} change: a long one is cut, and says so`);
    await (phone ? more.tap() : more.click());
    check(await p.getByText('remove_everything').first().waitFor({ timeout: 5000 }).then(() => true, () => false), `${tag} change: "Show all" shows its end`);
  }
  check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${tag} change: the page does not scroll sideways`);
  await ctx.close();
}

(async () => {
  const only = process.env.QA_ONLY || '';
  const env = { ...process.env, PORT: String(PORT), QA_PORT: String(PORT), QA_DIST: DIST, QA_DETACH: 'kept', QA_GENUI: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' };
  const stub = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs')], { env, stdio: ['ignore', 'inherit', 'inherit'] });
  let browser;
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined, args: ['--no-sandbox'] });
    for (const viewport of [{ width: 390, height: 844 }, { width: 1280, height: 800 }]) for (const theme of ['light', 'dark']) {
      if (!only || only === 'chat') await run(browser, viewport, theme);
      if (!only || only === 'change') await changes(browser, viewport, theme);
    }
  } catch (e) { check(false, `the run ended early: ${e.stack || e}`); } finally {
    if (browser) await browser.close();
    stub.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
