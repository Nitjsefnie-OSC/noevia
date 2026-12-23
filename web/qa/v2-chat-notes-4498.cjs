#!/usr/bin/env node
// noevia#4498 and noevia#4499 in a browser, with pictures: a reply watched here and the same reply after a reload and in a second tab show the
// same note and first-word time; a chat with archived messages says so above its first message. Phone (390x844, 568x320), tablet (820x1180) and
// computer (1280x720, 1440x900), light and dark; at each width the row stays inside the page and says the same in German.
//   npm run build && QA_SHOTS=<dir> node qa/v2-chat-notes-4498.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = Number(process.env.QA_PORT || 31878);
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const NOTE = 'Thinking reached its budget, so the answer was written without further reasoning.';
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };
const sse = (...evs) => evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('');

const HISTORY = [
  { role: 'user', content: 'Which of the three garden plans needs the least water?' },
  { role: 'assistant', model: 'Synthetic-27B', content: 'The gravel plan. It has no lawn, and its plants need water only in their first summer.\n\n- **Gravel:** about 40 litres a week\n- **Meadow:** about 120 litres a week\n- **Lawn:** about 400 litres a week', stats: { promptTokens: 120, completionTokens: 64, totalTokens: 184, tokensPerSecond: 38.5, elapsedMs: 9100, firstTokenSeconds: 6.61 }, warning: NOTE },
  { role: 'user', content: 'And the cheapest?' },
  { role: 'assistant', model: 'Synthetic-27B', content: 'The meadow plan: seed costs little, and it needs no edging.', stats: { completionTokens: 14, tokensPerSecond: 39.1, elapsedMs: 900, firstTokenSeconds: 0.42 } },
];

async function signIn(p) {
  await p.goto(`${BASE}/`);
  await p.locator('input[autocomplete^="username"], button').first().waitFor({ timeout: 10000 });
  if (!(await p.locator('input[autocomplete="current-password"]').count())) await p.getByRole('button', { name: /password instead|Passwort/ }).click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  const later = p.getByRole('button', { name: 'Set up later' });
  await p.locator('textarea').first().or(later).first().waitFor({ timeout: 15000 });
  if (await later.count()) { await later.click(); await p.locator('textarea').first().waitFor({ timeout: 10000 }); }
}
const facts = (p) => p.evaluate(() => {
  const row = document.querySelector('[data-chat-archived]');
  const r = row?.getBoundingClientRect(), first = document.querySelector('[data-role="user"]')?.getBoundingClientRect();
  return { row: row?.textContent ?? null, inside: !!r && r.left >= 0 && r.right <= innerWidth, above: !!r && !!first && r.bottom <= first.top + 1, sideways: document.documentElement.scrollWidth > innerWidth,
    note: document.querySelector('[data-reply-notice]')?.textContent ?? null, lines: [...document.querySelectorAll('[data-testid="turn-engine-metrics"]')].map((e) => e.textContent) };
});

(async () => {
  const stub = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const views = [[1280, 720, false], [1440, 900, false], [390, 844, true], [568, 320, true], [820, 1180, true]];
    for (const colorScheme of ['light', 'dark']) for (const [width, height, touch] of views) {
      const tag = `${colorScheme}-${width}`;
      await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' });
      const ctx = await browser.newContext({ viewport: { width, height }, hasTouch: touch, isMobile: touch && width < 700, colorScheme, locale: 'en-GB' });
      await ctx.addInitScript((c) => { try { const k = 'noevia-v2-theme'; if (!localStorage.getItem(k)) localStorage.setItem(k, c); } catch { /* fine */ } }, colorScheme);
      const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${tag}: page error ${e.message}`));
      await signIn(p);
      let answer = { history: HISTORY, revision: 'r1', archived: 214 };
      await ctx.route('**/api/chats/qa-c1/history', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: answer }) : r.fulfill({ json: { ok: true, revision: 'r2' } })));
      await p.goto(`${BASE}/#/chat/qa-c1`); await p.reload();
      await p.locator('[data-chat-archived]').waitFor({ timeout: 10000 });
      await p.waitForTimeout(500);
      await shot(p, `${tag}-end`);
      await p.locator('[data-chat-archived]').scrollIntoViewIfNeeded(); await p.waitForTimeout(150);
      let f = await facts(p);
      check(f.row === '214 older messages archived' && f.above && f.inside && !f.sideways, `${tag}: the row is above the first message and inside the page (${f.row})`);
      check(f.note === NOTE, `${tag}: a loaded reply shows its note`);
      if (width >= 1280) check(/first word in 6\.61 s/.test(f.lines[0]) && /first word in 0\.42 s/.test(f.lines[1]), `${tag}: each loaded reply shows its own first-word time`);
      const reply = p.locator('[data-reply-actions]').first(); if (!touch) await reply.hover({ force: true });
      await shot(p, `${tag}-top`);
      answer = { ...answer, archived: 1 }; await p.reload(); await p.locator('[data-chat-archived]').waitFor();
      check((await facts(p)).row === '1 older message archived', `${tag}: one message, in the singular`);
      answer = { history: HISTORY, revision: 'r1' }; await p.reload(); await p.locator('[data-reply-notice]').waitFor();
      check((await facts(p)).row === null, `${tag}: no row when nothing was archived`);
      await ctx.close();
    }
    // The reply watched here, then reloaded, then in a second tab: the stub keeps what this page saves.
    await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' });
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, locale: 'en-GB' });
    const p = await ctx.newPage(); await signIn(p);
    await ctx.route('**/api/chat', (r) => r.fulfill({ status: 200, headers: { 'content-type': 'text/event-stream' }, body: sse({ type: 'telemetry', timeToFirstToken: 6.61 }, { type: 'warning', text: NOTE }, { type: 'delta', text: 'QA budget answer.' }, { type: 'usage', completionTokens: 18, tokensPerSecond: 41.2, timeToFirstToken: 6.61 }, { type: 'done', model: 'm' }) }));
    const box = p.locator('textarea').first(); await box.fill('QA budget question'); await box.press('Enter');
    await p.getByText('QA budget answer.').first().waitFor(); await p.waitForTimeout(800);
    const read = async (q) => { const f = await facts(q); return `${f.note} | ${/first word in [\d.]+ s/.exec(f.lines.at(-1) || '')?.[0]}`; };
    const live = await read(p), want = `${NOTE} | first word in 6.61 s`;
    check(live === want, `the page that watched the reply: ${live.slice(-24)}`);
    const address = p.url();
    await p.reload(); await p.getByText('QA budget answer.').first().waitFor();
    check(await read(p) === want, `after a reload: the same note and time`);
    const second = await ctx.newPage(); await second.goto(address); await second.getByText('QA budget answer.').first().waitFor();
    check(await read(second) === want, `in a second tab: the same note and time`);
    // German, on a phone.
    const de = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, locale: 'de-DE', storageState: await ctx.storageState() });
    await de.route('**/api/chats/qa-c1/history', (r) => r.fulfill({ json: { history: HISTORY, revision: 'r1', archived: 1214 } }));
    const g = await de.newPage(); await g.goto(`${BASE}/#/chat/qa-c1`); await g.getByText('1.214 ältere Nachrichten archiviert').waitFor({ timeout: 10000 }).then(() => check(true, 'German: the row, with German digits'), () => check(false, 'German: the row, with German digits'));
    await shot(g, 'german-390'); await de.close(); await ctx.close();
  } catch (e) { check(false, `Error ${e.message.slice(0, 400)}`); } finally { await browser.close(); stub.kill(); }
  process.exit(failed ? 1 : 0);
})();
