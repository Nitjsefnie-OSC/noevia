#!/usr/bin/env node
// Playwright verification + screenshots for the S5 AI pane "Get a model with fit" (plan 2026-12-02-single-pane-models-providers §2.3, §5 S5, A1, A3, A4, A5, A7):
// the Models tab inside #/ai, a hub search through the server, a repository's quants with size, what is left and a Fits / Tight / Too big / unknown badge with
// the reason for MODELHOST, the approve dialog, the global downloads tray (real bytes, Cancel, kept across a reload, an indeterminate bar for an unknown size), the
// auto-tune a finished download queues (the model card's values and a Start button; it does not start by itself), and the member's read-only view, in light and
// dark at 1280, 768 and 390 px. #317: the open tray never covers the Available rows at 1280 (it is docked under the page: every Download button, scrolled
// into view, is the element under its own centre, and the tray's box does not meet the page's scroll area); a pasted repository link opens that repository's
// files and a pasted file link opens the approve dialog. Runs against the stub with QA_AI_PANE=1 QA_ENGINE_VIEW=1 QA_CATALOG=1. Every wait targets an element that only appears after
// the state change it checks; a wait whose absence is the failure is caught and checked.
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
const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();
const came = (pr) => pr.then(() => true, () => false);

function startStub(port) {
  return spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_ENGINE_VIEW: '1', QA_CATALOG: '1', QA_CATALOG_DL_MS: '40000' }, stdio: 'ignore' });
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
/** Opens #/ai and the Models tab by its button. On main the button leaves for #/engine, so the tab never shows: returns whether it came. */
async function openModels(p, base) {
  // From a blank page, so the dialog opens over Chat and not over whatever this window last showed.
  await p.goto('about:blank');
  await p.goto(`${base}/ui-v2.html#/ai`);
  await p.waitForSelector('[data-ai-tab="models"]', { timeout: 15000 });
  await p.click('[data-ai-tab="models"]');
  return came(p.waitForSelector('[data-ai-models]', { timeout: 8000 }));
}
async function search(p) {
  await p.click('[data-models-view="available"]');
  await p.fill('[data-hub-search]', 'synthetic');
  await p.getByRole('button', { name: 'Search', exact: true }).click();
  return came(p.waitForSelector('[data-hub-result="synthetic/Big-GGUF"]', { timeout: 10000 }));
}
const row = (p, repo, quant) => p.locator(`[data-hub-result="${repo}"] [data-quant-row="${quant}"]`);
async function expand(p, repo, quant) {
  await p.click(`[data-hub-result="${repo}"] button[aria-expanded]`);
  return came(p.waitForSelector(`[data-hub-result="${repo}"] [data-quant-row="${quant}"] [data-fit]`, { timeout: 10000 }));
}
const fitOf = async (p, repo, quant) => [await row(p, repo, quant).locator('[data-fit]').getAttribute('data-fit').catch(() => null), norm(await row(p, repo, quant).locator('[data-fit-why]').innerText().catch(() => ''))];
const chipOf = async (p, repo, quant) => norm(await row(p, repo, quant).locator('[data-fit-chip]').innerText().catch(() => ''));
const tuneStarts = (p) => p.evaluate(() => fetch('/api/qa-catalog').then((r) => r.json()).then((v) => v.tuneStarts));
/** #317: the tray covers nothing on the page. Each Download button is scrolled into view and must be the element under its own centre; the tray's box must
 *  not meet the box of the page's scroll area (the tray is docked below it from the md breakpoint up). */
async function trayClear(p, label) {
  const tray = await p.locator('[data-downloads-tray]').boundingBox();
  if (!tray) { fail(`${label}: the tray is there`); return; }
  const area = await p.locator('[data-ai-models]').evaluate((el) => { const v = el.closest('[data-slot="scroll-area-viewport"]'); const r = (v || document.documentElement).getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; });
  const meets = (a, b) => a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;
  check(!meets(tray, area), `${label}: the tray box (y ${Math.round(tray.y)}) does not meet the page's scroll area (ends at ${Math.round(area.y + area.height)})`);
  const buttons = p.locator('[data-quant-row] [data-quant-download]');
  const n = await buttons.count();
  let covered = [];
  for (let i = 0; i < n; i++) {
    const b = buttons.nth(i);
    await b.scrollIntoViewIfNeeded();
    // A disabled button takes no pointer events, so the point may land on its own row instead: anything inside that row is the page, not the tray.
    const hit = await b.evaluate((el) => { const r = el.getBoundingClientRect(); const at = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); const own = el.closest('[data-quant-row]') || el; return !!at && own.contains(at); });
    if (!hit) covered.push(i);
  }
  check(n > 0 && covered.length === 0, `${label}: every Download button (${n}) is clear of the tray${covered.length ? `; covered: ${covered.join(', ')}` : ''}`);
}
/** Unfolds the tray when it is folded (it starts folded on desktop when what it shows was already running). */
async function unfold(p) {
  const t = p.locator('[data-downloads-tray] [data-tray-toggle][aria-expanded="false"]');
  if (await t.count()) await t.click();
}
async function paste(p, text) {
  if (!(await p.locator('[data-hub-search]').count())) await p.click('[data-models-view="available"]');
  await p.fill('[data-hub-search]', text);
  await p.getByRole('button', { name: 'Search', exact: true }).click();
}
async function approve(p, repo, quant) {
  await row(p, repo, quant).locator('[data-quant-download]').click();
  const there = await came(p.waitForSelector('[data-approve-download] [data-approve-where]', { timeout: 8000 }));
  // The folder's path is read when the dialog opens and arrives just after it.
  await p.waitForFunction(() => /Goes to \//.test(document.querySelector('[data-approve-where]')?.textContent ?? ''), null, { timeout: 8000 }).catch(() => undefined);
  return there;
}

async function adminFlow(browser, base) {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 860 }, colorScheme: 'light' });
  const p = await ctx.newPage();
  await signIn(p, base, 'qa-v2');
  const tab = await openModels(p, base);
  check(tab, 'the Models tab opens inside the AI pane');
  if (!tab) { await shot(p, 's5-missing-models-tab'); await ctx.close(); return; }
  check(new URL(p.url()).hash === '#/settings/engine#ai-models', `the address is the dialog's Models page, on the AI models part (${new URL(p.url()).hash})`);
  check(/^On MODELHOST \(\d+\)$/.test(norm(await p.locator('[data-models-view="installed"]').innerText())), 'the installed view is named for MODELHOST with its count');

  // Search, then expand a quant.
  check(await search(p), 'the search finds repositories through the server');
  check(await p.locator('[data-hub-result="synthetic/Huge-GGUF"]').count() === 0, 'a repository too big for MODELHOST is hidden while "only fits" is on');
  check(await expand(p, 'synthetic/Big-GGUF', 'Q4_K_M'), 'a repository expands into its quants');
  // This stub has no placement routes: no choice is offered and the estimate counts both cards.
  check(await p.locator('[data-placement]').count() === 0, 'no placement picker without the server routes');
  const q4 = [(await fitOf(p, 'synthetic/Big-GGUF', 'Q4_K_M'))[0], await chipOf(p, 'synthetic/Big-GGUF', 'Q4_K_M')];
  check(q4[0] === 'fits' && q4[1] === 'Fits GPU0 + GPU1', `Q4_K_M fits on 2 cards (${q4})`);
  check(/^20\.0 GB$/.test(norm(await row(p, 'synthetic/Big-GGUF', 'Q4_K_M').locator('[data-quant-size]').innerText())), 'Q4_K_M shows its size and what is left');
  const q8 = [(await fitOf(p, 'synthetic/Big-GGUF', 'Q8_0'))[0], await chipOf(p, 'synthetic/Big-GGUF', 'Q8_0')];
  check(q8[0] === 'tight' && /^GPU0 \+ GPU1 \+ \d+\.\d GB RAM$/.test(q8[1]), `Q8_0 is tight with a RAM spill (${q8})`);
  check(await row(p, 'synthetic/Big-GGUF', 'F16').count() === 0, 'F16 is hidden by the fit switch');
  await p.click('[data-fit-only]');
  const f16Came = await came(p.waitForSelector('[data-hub-result="synthetic/Big-GGUF"] [data-quant-row="F16"] [data-fit="tooBig"]', { timeout: 5000 }));
  check(f16Came, 'with the switch off F16 shows as too big');
  if (f16Came) check(/^Needs 82\.5 GB; MODELHOST has /.test((await fitOf(p, 'synthetic/Big-GGUF', 'F16'))[1]), 'too big says what it needs and what MODELHOST has');
  check(await came(p.waitForSelector('[data-hub-result="synthetic/Huge-GGUF"]', { timeout: 5000 })), 'the too-big repository shows with the switch off');
  check(await expand(p, 'synthetic/Nosize-GGUF', 'Q4_K_M'), 'the repository without sizes expands');
  const ns = await fitOf(p, 'synthetic/Nosize-GGUF', 'Q4_K_M');
  check(ns[0] === 'unknown' && ns[1] === 'The model card has no size', `an unknown fit says why (${ns})`);
  check(await row(p, 'synthetic/Nosize-GGUF', 'Q4_K_M').locator('[data-quant-download]').isDisabled(), 'no download without a size');
  await shot(p, 's5-available-1280-light');

  // Approve, then the tray shows progress, then a reload keeps it, then cancel.
  check(await approve(p, 'synthetic/Big-GGUF', 'Q4_K_M'), 'the approve dialog opens');
  const dlg = norm(await p.locator('[data-approve-download]').innerText());
  check(/Size: 20\.0 GB/.test(dlg) && /Fits GPU0 \+ GPU1/.test(dlg) && /Goes to \/models on MODELHOST/.test(dlg), `the dialog names size, fit and where (${dlg})`);
  // Wait for the dialog's open animation to finish so the shot shows it fully drawn, not mid fade-in.
  await p.waitForFunction(() => document.getAnimations().every((a) => a.playState !== 'running'), null, { timeout: 5000 }).catch(() => fail('the approve dialog finishes opening'));
  await shot(p, 's5-approve-1280-light');
  await p.click('[data-approve-confirm]');
  const job = await came(p.waitForSelector('[data-downloads-tray] [data-tray-job][data-job-status="downloading"]', { timeout: 8000 }));
  check(job, 'the tray shows the download');
  if (job) {
    const first = norm(await p.locator('[data-tray-job] [data-tray-bytes]').first().innerText());
    const moved = await came(p.waitForFunction((t) => { const e = document.querySelector('[data-tray-job] [data-tray-bytes]'); return e && e.textContent.trim() !== t; }, first, { timeout: 10000 }));
    const now = norm(await p.locator('[data-tray-job] [data-tray-bytes]').first().innerText());
    check(moved && /^\d+\.\d GB of 20\.0 GB$/.test(now), `the tray counts real bytes (${first} → ${now})`);
    check(!/%|min|sec/.test(norm(await p.locator('[data-downloads-tray]').innerText())), 'no percent and no time left in the tray');
    await trayClear(p, '1280 light, download running');
    await p.locator('[data-quant-row="Q4_K_M"]').first().scrollIntoViewIfNeeded();
    await shot(p, 's5-tray-1280-light');
    await p.reload();
    const foldedAfter = await came(p.waitForSelector('[data-downloads-tray] [data-tray-toggle][aria-expanded="false"]', { timeout: 10000 }));
    check(foldedAfter && /1 running/.test(norm(await p.locator('[data-tray-toggle]').innerText())), 'after a reload the running download is kept, folded with its count (nothing new, nothing waits)');
    await unfold(p);
    check(await came(p.waitForSelector('[data-downloads-tray] [data-tray-job][data-job-status="downloading"]', { timeout: 10000 })), 'a reload keeps the tray (read from the server)');
    await p.click('[data-downloads-tray] [data-tray-cancel]');
    check(await came(p.waitForSelector('[data-downloads-tray] [data-tray-job][data-job-status="canceled"]', { timeout: 8000 })), 'Cancel stops the download');
  }

  // A small download finishes: the card values and the queued auto-tune with a Start button that did not start by itself.
  await openModels(p, base);
  await search(p);
  await expand(p, 'synthetic/Tiny-GGUF', 'Q4_K_M');
  await approve(p, 'synthetic/Tiny-GGUF', 'Q4_K_M');
  await p.click('[data-approve-confirm]');
  const tune = await came(p.waitForSelector('[data-downloads-tray] [data-tray-tune][data-tune-state="waiting"] [data-tune-start]', { timeout: 20000 }));
  check(tune, 'a finished download queues its auto-tune with a Start button');
  if (tune) {
    const card = norm(await p.locator('[data-tray-tune] [data-tune-card]').first().innerText());
    check(/temperature 0\.7/.test(card) && /top_p 0\.95/.test(card) && /kind chat/.test(card), `the model card values show (${card})`);
    check(/Auto-tune queued: waiting for your OK/.test(norm(await p.locator('[data-tray-tune]').first().innerText())), 'the queue item says it waits for the OK');
    await p.waitForTimeout(2500);
    check(await tuneStarts(p) === 0, 'the auto-tune did not start on its own');
    check(await p.locator('[data-downloads-tray] [data-tray-toggle][aria-expanded="true"]').count() === 1, 'the waiting auto-tune keeps the tray unfolded');
    await trayClear(p, '1280 light, auto-tune waiting');
    await p.locator('[data-hub-result="synthetic/Tiny-GGUF"] [data-quant-row="Q4_K_M"]').scrollIntoViewIfNeeded();
    await shot(p, 's5-tune-queued-1280-light');
    await p.click('[data-tray-tune] [data-tune-start]');
    check(await came(p.waitForSelector('[data-tray-tune][data-tune-state="running"]', { timeout: 8000 })), 'Start starts it');
    check(await tuneStarts(p) === 1, 'exactly one start, from the click');
  }

  // A download whose size is unknown: an indeterminate bar.
  await p.evaluate(() => fetch('/api/qa-catalog', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ unknownJob: true }) }));
  await p.reload();
  await p.waitForSelector('[data-downloads-tray] [data-tray-toggle]', { timeout: 10000 }).catch(() => undefined);
  await unfold(p);
  check(await came(p.waitForSelector('[data-downloads-tray] [data-indeterminate]', { timeout: 10000 })), 'an unknown size gets an indeterminate bar');
  check(/so far, size unknown/.test(norm(await p.locator('[data-downloads-tray]').innerText())), 'and says the size is unknown');
  await ctx.close();
}

/** Narrows the window to a phone. A dialog that was open gives way to the phone's own page, which starts afresh. */
async function narrow(p) {
  await p.setViewportSize({ width: 390, height: 844 });
  await p.waitForFunction(() => !location.hash.startsWith('#/settings'), null, { timeout: 8000 });
  await p.waitForSelector('[data-ai-models]', { timeout: 10000 });
}

/** #317: Available also takes what the Engine "Get a model" section takes: a pasted repository link or id, and a direct file link. */
async function pasteFlow(p, base, scheme) {
  await p.setViewportSize({ width: 1280, height: 860 });
  check(await openModels(p, base), `${scheme}: the Models tab opens`);
  if (!(await p.locator('[data-ai-models]').count())) { await shot(p, `s5-paste-open-${scheme}`); return; }
  await paste(p, 'https://huggingface.co/synthetic/Big-GGUF/tree/main');
  const files = await came(p.waitForSelector('[data-hub-result="synthetic/Big-GGUF"] [data-quant-row="Q4_K_M"] [data-fit]', { timeout: 10000 }));
  check(files && await p.locator('[data-hub-result]').count() === 1, `${scheme}: a pasted repository link opens that repository's files (and only it)`);
  await paste(p, 'synthetic/Big-GGUF:Q8_0');
  check(await came(p.waitForSelector('[data-hub-result="synthetic/Big-GGUF"] [data-quant-row="Q8_0"][data-wanted]', { timeout: 10000 })), `${scheme}: the pasted quant is marked`);
  await p.locator('[data-quant-row="Q8_0"]').scrollIntoViewIfNeeded();
  await shot(p, `s5-paste-repo-1280-${scheme}`);
  await narrow(p);
  await paste(p, 'synthetic/Big-GGUF:Q8_0');
  await p.locator('[data-quant-row="Q8_0"]').scrollIntoViewIfNeeded();
  await shot(p, `s5-paste-repo-390-${scheme}`);
  await p.setViewportSize({ width: 1280, height: 860 });
  const asked = [];
  const onReq = (r) => { if (r.method() === 'POST' && /\/api\/model-manager\/downloads$/.test(new URL(r.url()).pathname)) asked.push(r.url()); };
  p.on('request', onReq);
  await paste(p, 'https://files.example.net/models/Direct-Q4_K_M.gguf');
  const dlg = await came(p.waitForSelector('[data-approve-download] [data-approve-from]', { timeout: 8000 }));
  check(dlg && /From files\.example\.net/.test(norm(await p.locator('[data-approve-download]').innerText())), `${scheme}: a pasted file link opens the approve dialog naming its host`);
  await p.waitForFunction(() => document.getAnimations().every((a) => a.playState !== 'running'), null, { timeout: 5000 }).catch(() => undefined);
  await shot(p, `s5-paste-file-1280-${scheme}`);
  await p.getByRole('button', { name: 'Cancel', exact: true }).click();
  // Back through the dialog, then narrowed: the approve dialog works on the phone's page too.
  await p.setViewportSize({ width: 1280, height: 860 });
  check(await openModels(p, base), `${scheme}: the Models tab opens again`);
  await narrow(p);
  await paste(p, 'https://files.example.net/models/Direct-Q4_K_M.gguf');
  check(await came(p.waitForSelector('[data-approve-download] [data-approve-from]', { timeout: 8000 })), `${scheme} 390: the approve dialog opens on a phone`);
  await p.waitForFunction(() => document.getAnimations().every((a) => a.playState !== 'running'), null, { timeout: 5000 }).catch(() => undefined);
  await shot(p, `s5-paste-file-390-${scheme}`);
  await p.getByRole('button', { name: 'Cancel', exact: true }).click();
  await p.waitForTimeout(300);
  check(asked.length === 0, `${scheme}: nothing downloads from a paste without the click`);
  p.off('request', onReq);
  await p.setViewportSize({ width: 1280, height: 860 });
}

async function looks(browser, base) {
  for (const scheme of ['light', 'dark']) {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 860 }, colorScheme: scheme });
    const p = await ctx.newPage();
    await signIn(p, base, 'qa-v2');
    await pasteFlow(p, base, scheme);
    if (!(await openModels(p, base)) || !(await search(p)) || !(await expand(p, 'synthetic/Big-GGUF', 'Q4_K_M'))) { fail(`${scheme}: models tab for screenshots`); await ctx.close(); continue; }
    // The tray unfolded over the Available rows at 1280: docked below the page, it covers none of them.
    await p.setViewportSize({ width: 1280, height: 860 });
    await unfold(p);
    await trayClear(p, `${scheme} 1280, tray unfolded`);
    await p.locator('[data-quant-row="Q4_K_M"]').first().scrollIntoViewIfNeeded();
    await shot(p, `s5-tray-open-1280-${scheme}`);
    for (const [w, h] of [[1280, 860], [768, 1000], [390, 844]]) {
      // Narrowed to a phone, the dialog gives way to the phone's own page: search again there.
      if (w === 390) { await narrow(p); check(await search(p) && await expand(p, 'synthetic/Big-GGUF', 'Q4_K_M'), `${scheme} 390: the files are found on the phone's page`); }
      else await p.setViewportSize({ width: w, height: h });
      await p.waitForSelector('[data-quant-row="Q4_K_M"] [data-fit]');
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(overflow <= 0, `${scheme} ${w}: no horizontal page scroll (${overflow})`);
      // The dialog eases to its new width; read the tray once it is there.
      await p.waitForFunction((width) => { const r = document.querySelector('[data-downloads-tray]')?.getBoundingClientRect(); return !!r && r.x >= 0 && r.right <= width; }, w, { timeout: 5000 }).catch(() => undefined);
      const tray = await p.locator('[data-downloads-tray]').boundingBox();
      check(!!tray && tray.x >= 0 && tray.x + tray.width <= w, `${scheme} ${w}: the tray stays on screen (${tray && Math.round(tray.x)}+${tray && Math.round(tray.width)})`);
      await p.locator('[data-quant-row="Q4_K_M"]').scrollIntoViewIfNeeded();
      await shot(p, `s5-models-${w}-${scheme}`);
    }
    // On a phone the tray starts folded, so it does not cover the page; its header unfolds it.
    await p.reload();
    const folded = await came(p.waitForSelector('[data-downloads-tray] [data-tray-toggle][aria-expanded="false"]', { timeout: 10000 }));
    check(folded, `${scheme} 390: the tray starts folded on a phone`);
    await shot(p, `s5-tray-folded-390-${scheme}`);
    if (folded) {
      await p.click('[data-tray-toggle]');
      check(await came(p.waitForSelector('[data-downloads-tray] [data-tray-job]', { timeout: 5000 })), `${scheme} 390: the header unfolds it`);
      await shot(p, `s5-tray-open-390-${scheme}`);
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
    const tab = await openModels(p, base);
    check(tab, `${scheme}: member: the Models tab opens inside the AI pane`);
    if (tab) {
      check(await came(p.waitForSelector('[data-ai-models] [data-models-view="installed"]', { timeout: 5000 })), `${scheme}: member: the installed view shows`);
      check(await p.locator('[data-models-view="available"], [data-hub-search]').count() === 0, `${scheme}: member: no Available tab and no search`);
      check(/Only an administrator can get new models\./.test(await p.locator('[data-ai-models]').innerText()), `${scheme}: member: says why`);
      check(await p.locator('[data-downloads-tray]').count() === 0, `${scheme}: member: no downloads tray`);
      check(!asked.some((u) => u.startsWith('/api/model-manager/') || u.startsWith('/api/models/autotune/queue')), `${scheme}: member asks the model service nothing`);
    }
    await shot(p, `s5-member-1280-${scheme}`);
    await p.setViewportSize({ width: 390, height: 844 });
    await shot(p, `s5-member-390-${scheme}`);
    await ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { fail(`${DIST} has no index.html: run npm run build first`); process.exit(1); }
  const stubs = [];
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    // A fresh stub per account: the stub keeps one signed-in user, its downloads and its queue.
    for (const [port, run] of [[PORT, async (b, base) => { await adminFlow(b, base); await looks(b, base); }], [takePort(), memberRun]]) {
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
