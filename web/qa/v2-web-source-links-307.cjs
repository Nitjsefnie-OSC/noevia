#!/usr/bin/env node
// Playwright verification + screenshots for web#307 (sources a phone can open) at 1280x800 and 390x844 (touch), light and dark.
// The stub answers a message with "web307" like a prefetched web search (qa/v2-stub-server.cjs `web307`):
//   - "public": the search marked public (as the gate's own path sends it), a public read with plain text, a private read. The Sources row
//     lists the sites; the opened search card lists its pages as links and its raw text (indented) has linked addresses; the public text card
//     links its addresses; the private card links nothing. Every link opens a new tab with no opener, wraps inside the card, and on a phone
//     has a 44 px tap area. After a reload the row and the links are still there.
//   - "prefetch": the shape noevia-rs main sends today (no `public`, noevia-rs#936): no Sources row, no links in the card.
// Every wait is on an element that only appears after the change it checks. A fresh stub per viewport.
//   npm run build && QA_SHOTS=<dir> node qa/v2-web-source-links-307.cjs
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
const SOURCES = '[role="group"][aria-label="Sources"]';
const CARDS = '[data-steps-list]';
/** The steps of the last reply, opened (A53: the tool rows are in there). */
async function openSteps(p, tap) {
  const toggle = p.locator('[data-live-steps="over"] [data-steps-toggle]').last();
  await toggle.waitFor({ state: 'visible', timeout: 15000 });
  if ((await toggle.getAttribute('aria-expanded')) !== 'true') { await tap(toggle); await p.waitForTimeout(600); }
}

/** Each link's address, new-tab and opener attributes, its hit height (its smallest line box, or the `phone:tap` ::after when that is
 *  taller) and whether it stays inside its card. */
const linkFacts = (loc) => loc.evaluateAll((els) => els.map((e) => {
  const rects = [...e.getClientRects()];
  const card = e.closest('li') || e.parentElement;
  const c = card.getBoundingClientRect();
  return {
    href: e.getAttribute('href'), target: e.getAttribute('target'), rel: e.getAttribute('rel'),
    tapH: Math.round(Math.max(Math.min(...rects.map((r) => r.height)), (() => { const a = getComputedStyle(e, '::after'); return a.content === 'none' ? 0 : parseFloat(a.height) || 0; })())),
    inside: rects.every((r) => r.left >= c.left - 1 && r.right <= c.right + 1),
  };
}));

// Chat mode, then send and wait for the message to show as sent: a fresh phone page can swallow the first tap while it settles (as in
// qa/v2-pb41-polish.cjs).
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

async function openCard(p, tap, name) {
  await openSteps(p, tap);
  const row = p.locator(`${CARDS} li[data-step-call="${name}"]`).last();
  const trigger = row.locator('button').first();
  if ((await trigger.getAttribute('aria-expanded')) !== 'true') await tap(trigger);
  return row;
}

async function checkPublic(p, tag, phone, tap, when) {
  const row = p.locator(SOURCES).last();
  await row.locator('a[data-web-source]').first().waitFor({ state: 'visible', timeout: 10000 });
  const sites = await row.locator('a[data-web-source]').allInnerTexts();
  // #4034: a source is named by its page title where the search gave one, so the site is read from the address.
  const hosts = await row.locator('a[data-web-source]').evaluateAll((els) => els.map((e) => new URL(e.href).hostname.replace(/^www\./, '')));
  check(hosts[0] === 'herodevs.com' && hosts.includes('nodejs.org') && hosts.includes('en.wikipedia.org'), `${tag} ${when}: the Sources row lists the searched sites (${hosts.join(', ')})`);
  check(/^Node\.js Versions/.test(sites[0]) && new Set(sites).size === sites.length, `${tag} ${when}: each source has its own name, the page title where there is one (${sites.join(', ')})`);
  check(!(await row.innerText()).includes('nas.example.test'), `${tag} ${when}: no private address in the Sources row`);
  const chips = await linkFacts(row.locator('a[data-web-source]'));
  check(chips.every((x) => x.target === '_blank' && x.rel === 'noopener noreferrer'), `${tag} ${when}: source links open a new tab with no opener`);

  const search = await openCard(p, tap, 'tavily_search');
  await search.locator('a[data-tool-page]').first().waitFor({ state: 'visible', timeout: 10000 });
  const pages = await linkFacts(search.locator('a[data-tool-page]'));
  check(pages.length === 2 && pages[0].href.startsWith('https://www.herodevs.com/') && pages.every((x) => x.target === '_blank' && x.rel === 'noopener noreferrer'), `${tag} ${when}: the search card lists 2 page links (${pages.map((x) => x.href).join(', ')})`);
  check(pages.every((x) => x.inside), `${tag} ${when}: page links stay inside the card`);
  if (phone) check(pages.every((x) => x.tapH >= 44), `${tag} ${when}: each page link is a 44 px tap target (${pages.map((x) => x.tapH).join('/')} px)`);
  await search.scrollIntoViewIfNeeded();
  await shot(p, `web307-search-card-${when}-${tag}`);
  await tap(search.getByRole('button', { name: 'Show the raw result' }));
  const rawLinks = search.locator('pre a[data-tool-link]');
  await rawLinks.first().waitFor({ state: 'visible', timeout: 10000 });
  const raw = await linkFacts(rawLinks);
  check(raw.length === 2 && raw.every((x) => x.href.startsWith('https://') && x.target === '_blank' && x.rel === 'noopener noreferrer'), `${tag} ${when}: the raw result links its 2 addresses, never javascript: (${raw.map((x) => x.href).join(', ')})`);
  check(raw.every((x) => x.inside), `${tag} ${when}: raw-text links wrap inside the card`);
  if (phone) check(raw.every((x) => x.tapH >= 44), `${tag} ${when}: each raw-text link has a 44 px tap area (${raw.map((x) => x.tapH).join('/')} px)`);
  const pre = search.locator('pre').last();
  const fits = await pre.evaluate((el) => el.scrollWidth <= el.clientWidth + 1);
  check(fits, `${tag} ${when}: the raw result does not scroll sideways`);
  check((await pre.innerText()).includes('\n  "query": "latest Node.js LTS release"'), `${tag} ${when}: the raw JSON reads one field a line`);
  await pre.scrollIntoViewIfNeeded();
  await shot(p, `web307-search-raw-${when}-${tag}`);

  const wiki = await openCard(p, tap, 'wikipedia_search');
  const wikiLinks = wiki.locator('pre a[data-tool-link]');
  await wikiLinks.first().waitFor({ state: 'visible', timeout: 10000 });
  const w = await linkFacts(wikiLinks);
  check(w.length === 2 && w[0].href === 'https://en.wikipedia.org/wiki/Node.js', `${tag} ${when}: the public text card links its addresses (${w.map((x) => x.href).join(', ')})`);
  check(w.every((x) => x.inside), `${tag} ${when}: a long address wraps inside the card`);
  if (phone) check(w.every((x) => x.tapH >= 44), `${tag} ${when}: each text link has a 44 px tap area (${w.map((x) => x.tapH).join('/')} px)`);
  const note = await openCard(p, tap, 'nc_notes_get_note');
  await note.locator('pre', { hasText: 'nas.example.test' }).waitFor({ state: 'visible', timeout: 10000 });
  check(await note.locator('a').count() === 0, `${tag} ${when}: the private card links nothing`);
  check(await p.locator('a[href^="javascript:" i], a[href^="data:" i]').count() === 0, `${tag} ${when}: no javascript: or data: link on the page`);
  const pageFits = await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
  check(pageFits, `${tag} ${when}: the page does not scroll sideways`);
  await wiki.scrollIntoViewIfNeeded();
  await shot(p, `web307-text-cards-${when}-${tag}`);
}

async function runViewport(browser, opts) {
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  try { await runPage(p, opts); } catch (e) {
    await shot(p, `web307-error-${opts.colorScheme}-${opts.viewport.width}`).catch(() => undefined);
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
  await p.locator(SOURCES).last().scrollIntoViewIfNeeded();
  await shot(p, `web307-answer-${tag}`);
  await checkPublic(p, tag, phone, tap, 'live');
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  await savedTranscript(p, ANSWER); // the transcript save after the reply
  await p.reload();
  await p.locator('[data-role="assistant"]', { hasText: ANSWER }).last().waitFor({ state: 'visible', timeout: 15000 });
  await checkPublic(p, tag, phone, tap, 'reloaded');

  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' }); // a hash-only goto keeps the old page; a fresh composer takes the text
  await send(p, tap, 'QA web307 prefetch: what is the latest Node.js LTS release?');
  const search = await openCard(p, tap, 'tavily_search');
  await search.locator('pre', { hasText: 'herodevs.com' }).waitFor({ state: 'visible', timeout: 10000 });
  check(await p.locator(SOURCES).count() === 0, `${tag} prefetch: no Sources row without public (noevia-rs#936)`);
  check(await search.locator('a').count() === 0, `${tag} prefetch: the card links nothing without public`);
  await shot(p, `web307-prefetch-${tag}`);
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
