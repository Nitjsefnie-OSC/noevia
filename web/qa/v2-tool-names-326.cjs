#!/usr/bin/env node
// Playwright verification + screenshots for web#326 (tool cards show a plain label, never the raw tool id or the vendor behind it)
// at 1280x800 and 390x844 (touch), light and dark. The stub answers "web307" like a prefetched web search (qa/v2-stub-server.cjs
// `web307`): three tool cards, for tavily_search, wikipedia_search and nc_notes_get_note. Each step, once opened, reads "Web search", "Wikipedia
// search" and "Read a note"; no visible text on the page says "tavily", folded or opened; each card keeps its raw id in a title
// attribute; the label fits its card and the page does not scroll sideways. After a reload the same holds.
// Every wait is on an element that only appears after the change it checks. A fresh stub per viewport.
//   npm run build && QA_SHOTS=<dir> node qa/v2-tool-names-326.cjs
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
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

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
  await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 }); }
}

const ANSWER = 'Node.js 26 is the current LTS line.';
const CARDS = '[data-steps-list]';
const EXPECTED = [['tavily_search', 'Web search'], ['wikipedia_search', 'Wikipedia search'], ['nc_notes_get_note', 'Read a note']];

// Chat mode, then send and wait for the message to show as sent: a fresh phone page can swallow the first tap while it settles (as in
// qa/v2-web-source-links-307.cjs).
async function send(p, tap, text) {
  await p.locator('textarea[aria-label="Message"]:visible').waitFor({ state: 'visible', timeout: 15000 });
  const trigger = p.locator('[data-mode-trigger="codeTask"]:visible');
  if (await trigger.count()) { await tap(trigger.first()); await tap(p.getByRole('menuitem', { name: 'Chat' })); await p.locator('[data-mode-trigger="chat"]:visible').waitFor({ timeout: 10000 }); }
  const radio = p.locator('[role="radio"][data-mode="chat"][aria-checked="false"]:visible');
  if (await radio.count()) { await tap(radio.first()); await p.locator('[role="radio"][data-mode="chat"][aria-checked="true"]:visible').waitFor({ timeout: 10000 }); }
  await p.locator('textarea[aria-label="Message"]:visible').fill(text);
  const before = await p.locator('[data-role="user"]').count();
  let sent = false;
  for (let i = 0; i < 3 && !sent; i++) {
    await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
    sent = await p.waitForFunction((n) => document.querySelectorAll('[data-role="user"]').length > n, before, { timeout: 5000 }).then(() => true, () => false);
  }
  if (!sent) throw new Error('the message was not sent');
  await p.locator('[data-role="assistant"]', { hasText: ANSWER }).last().waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('button[aria-label="Send"]').waitFor({ state: 'visible', timeout: 15000 });
}

/** The tool steps of the last reply, each opened: the tool's name in words, its title, and whether it fits inside its row. */
const cardFacts = (p) => p.locator(CARDS).last().evaluate((ol) => [...ol.querySelectorAll('li[data-step-call]')].map((li) => {
  const label = li.querySelector('[data-step-inside] p[title]');
  const card = li.getBoundingClientRect();
  const r = label ? label.getBoundingClientRect() : { left: 0, right: 0 };
  return { text: label ? label.textContent : '', title: label ? label.getAttribute('title') : null, inside: r.left >= card.left - 1 && r.right <= card.right + 1 };
}));

async function checkCards(p, tag, tap, when) {
  const list = p.locator(CARDS).last();
  const toggle = p.locator('[data-live-steps="over"] [data-steps-toggle]').last();
  await toggle.waitFor({ state: 'visible', timeout: 15000 });
  check(!/tavily|_/.test(await toggle.getAttribute('aria-label')), `${tag} ${when}: the folded line holds no raw tool id`);
  if ((await toggle.getAttribute('aria-expanded')) !== 'true') { await tap(toggle); await p.waitForTimeout(600); }
  for (const [id] of EXPECTED) await tap(list.locator(`li[data-step-call="${id}"] button`).first());
  const facts = await cardFacts(p);
  check(JSON.stringify(facts.map((f) => f.text)) === JSON.stringify(EXPECTED.map((e) => e[1])), `${tag} ${when}: the cards read ${facts.map((f) => `"${f.text}"`).join(', ')}`);
  check(JSON.stringify(facts.map((f) => f.title)) === JSON.stringify(EXPECTED.map((e) => e[0])), `${tag} ${when}: each card keeps its raw id as a title (${facts.map((f) => f.title).join(', ')})`);
  check(facts.every((f) => f.inside), `${tag} ${when}: each label fits inside its card`);
  const folded = await p.evaluate(() => document.body.innerText);
  check(!/tavily/i.test(folded), `${tag} ${when}: no visible text says "tavily" with the cards folded`);
  check(!/\b(tavily|wikipedia|diary)_[a-z_]+/.test(folded), `${tag} ${when}: no snake_case tool id is visible`);
  await list.scrollIntoViewIfNeeded();
  await shot(p, `web326-cards-${when}-${tag}`);
  const opened = await p.evaluate(() => document.body.innerText);
  check(!/tavily/i.test(opened), `${tag} ${when}: no visible text says "tavily" with the search card open`);
  check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${tag} ${when}: the page does not scroll sideways`);
  await shot(p, `web326-search-open-${when}-${tag}`);
}

async function runViewport(browser, opts) {
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  try { await runPage(p, opts); } catch (e) {
    await shot(p, `web326-error-${opts.colorScheme}-${opts.viewport.width}`).catch(() => undefined);
    console.log(`PAGE TEXT: ${(await p.evaluate(() => document.body.innerText).catch(() => '')).slice(0, 1500).replace(/\s+/g, ' ')}`);
    throw e;
  } finally { await ctx.close(); }
}

async function runPage(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await send(p, tap, 'QA web307 public: what is the latest Node.js LTS release?');
  await checkCards(p, tag, tap, 'live');
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  await savedTranscript(p, ANSWER); // the transcript save after the reply
  await p.reload();
  await p.locator('[data-role="assistant"]', { hasText: ANSWER }).last().waitFor({ state: 'visible', timeout: 15000 });
  await checkCards(p, tag, tap, 'reloaded');
}

/** The real condition behind a fixed wait after a reply: the stub holds the chat's saved transcript with `needle` in an assistant entry
 *  (GET /api/chats/<id>/history, what a reload reads back). Polls every 50 ms for at most `timeoutMs` and then goes on either way, so a
 *  condition that never shows costs the wait but cannot fail a run by itself; a save that lands at once costs about nothing. */
async function savedTranscript(p, needle, { hash, timeoutMs = 15000 } = {}) {
  const at = hash ?? (await p.evaluate(() => window.location.hash));
  const id = (/^#\/chat\/([^/?]+)/.exec(at) || [])[1];
  const until = Date.now() + timeoutMs;
  while (id && Date.now() < until) {
    try {
      const r = await p.request.get(`${BASE}/api/chats/${encodeURIComponent(id)}/history`);
      const h = r.ok() ? (await r.json()).history : [];
      if (Array.isArray(h) && h.some((m) => m && m.role === 'assistant' && typeof m.content === 'string' && m.content.includes(needle))) return true;
    } catch {}
    await new Promise((r) => setTimeout(r, 50));
  }
  return false;
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const colorScheme of ['light', 'dark']) {
      for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme }]) {
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
        try {
          await waitUp();
          await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' }).catch(() => undefined);
          await runViewport(browser, opts);
        } catch (e) {
          fail(`${colorScheme}-${opts.viewport.width}: ${e.stack || e.message}`);
        } finally {
          server.kill();
          await new Promise((r) => server.once('exit', r));
        }
      }
    }
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
