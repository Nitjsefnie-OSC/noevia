#!/usr/bin/env node
// Playwright verification + screenshots for web#328 (the Agents screen speaks the interface language) at 1280x800 and 390x844 (touch),
// light and dark, in German (browser locale de-DE; the account language is "system"). L38 PR 1 removed the sample feed, the approvals drawer and the
// sample task composer this script used to drive (and L38 PR 7b removed their agents.appr.* keys), so it now checks the one real Agents composer
// (AgentDraft): its placeholder, its approval chip, and, with full auto allowed (the stub runs with QA_FULL_AUTO=1), the approval menu, whose options read
// like the chip they select, with the explanation as the option's hint. Each spot is checked for the German words from the catalogue, for no English
// left, and for German that fits without sideways overflow. Every wait is on an element, never on English text.
//   npm run build && QA_SHOTS=<dir> node qa/v2-agents-i18n-328.cjs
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

/** A catalogue value read from the source (the check compares with the catalogue, not a copy of the German). */
function word(loc, key) {
  const area = key.split('.')[0];
  const text = fs.readFileSync(path.join(ROOT, 'src', 'v2', 'i18n', area, `${loc}.ts`), 'utf8');
  const m = new RegExp(`"${key.replace(/\./g, '\\.')}": ("(?:[^"\\\\]|\\\\.)*")`).exec(text);
  if (!m) throw new Error(`${area}/${loc} has no ${key}`);
  return JSON.parse(m[1]);
}
const de = (k) => word('de-DE', k);
const en = (k) => word('en-GB', k);

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}
const post = (p, body = {}) => fetch(`${BASE}${p}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });

/** No English left: none of these English sentences shows in `text`. */
const escapeRe = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const noEnglish = (text, keys) => keys.filter((k) => en(k) !== de(k) && new RegExp(`(^|[^\\p{L}])${escapeRe(en(k))}(?![\\p{L}])`, 'u').test(text)).map(en);
/** Elements inside `root` whose text runs past their own box (German is longer than English). */
const overflowing = (loc) => loc.evaluateAll((roots) => roots.flatMap((root) => [...root.querySelectorAll('button, span, p, h2, label, li')]
  .filter((e) => e.children.length === 0 && e.textContent.trim() && !e.closest('.sr-only') && getComputedStyle(e).display !== 'inline' && e.scrollWidth > e.clientWidth + 1)
  .map((e) => e.textContent.trim())));
const pageFits = (p) => p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);

async function runViewport(browser, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  await post('/api/auth/logout');
  const login = await post('/api/auth/login/password', { username: 'qa-v2', password: 'qa-v2-password' });
  if (login.status !== 200) throw new Error(`sign-in failed (${login.status})`);
  const ctx = await browser.newContext({ ...opts, locale: 'de-DE' });
  const p = await ctx.newPage();
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  try {
    await p.goto(`${BASE}/ui-v2.html#/agents`);
    const box = p.locator('textarea#agent-home-draft');
    await box.waitFor({ state: 'visible', timeout: 20000 });
    check(await box.getAttribute('placeholder') === de('agents.feed.composerPlaceholder'), `${tag}: the composer placeholder is German (${await box.getAttribute('placeholder')})`);

    // The bare composer keeps the approval mode in its + menu; the menu options read in German.
    const plus = p.locator('button[data-bare-plus]');
    await plus.waitFor({ state: 'visible', timeout: 15000 });
    check(await plus.getAttribute('aria-label') === de('agents.feed.plusAria'), `${tag}: the + button is named in German`);
    const left = noEnglish(await p.locator('body').innerText(), ['agents.feed.composerPlaceholder', 'agents.draft.ask', 'agents.appr.chipAuto']);
    check(left.length === 0, `${tag}: no English on the Agents composer (${left.join(' | ') || 'none'})`);
    check(await pageFits(p), `${tag}: the Agents screen does not scroll sideways`);
    await shot(p, `agents328-draft-${tag}`);

    await tap(plus);
    const menu = p.locator('[data-bare-menu]');
    await menu.waitFor({ state: 'visible', timeout: 10000 });
    const ask = menu.locator('[data-draft-approval-choice="ask"]');
    const auto = menu.locator('[data-draft-approval-choice="auto"]');
    check((await ask.innerText()).trim() === de('agents.draft.ask'), `${tag}: the menu option reads "${de('agents.draft.ask')}"`);
    check(await ask.getAttribute('title') === de('agents.draft.askHint'), `${tag}: the explanation is the option's hint ("${de('agents.draft.askHint')}")`);
    check((await auto.innerText()).trim() === de('agents.appr.chipAuto'), `${tag}: the second option reads "${de('agents.appr.chipAuto')}"`);
    const over = await overflowing(menu);
    check(over.length === 0, `${tag}: the German approval text fits (${over.join(' | ') || 'no overflow'})`);
    await shot(p, `agents328-approvals-${tag}`);
    await tap(auto);
    check(await auto.getAttribute('aria-pressed') === 'true' && await ask.getAttribute('aria-pressed') === 'false', `${tag}: after picking, "${de('agents.appr.chipAuto')}" is the one selected`);
    await p.keyboard.press('Escape');
    await menu.waitFor({ state: 'hidden', timeout: 10000 });

    // Sending starts a task: the link to it is German.
    await box.fill('QA: Notizen aufräumen');
    await tap(p.locator('[data-draft-send]'));
    const link = p.locator('[data-draft-open-task]').last();
    await link.waitFor({ state: 'visible', timeout: 15000 });
    const words = (await link.innerText()).trim();
    check([de('agents.draft.openTask'), de('agents.feed.inspectRun')].includes(words), `${tag}: the started task's link is German (${words})`);
    const sentLeft = noEnglish(await p.locator('body').innerText(), ['agents.draft.started', 'agents.draft.openTask', 'agents.feed.inspectRun', 'agents.feed.routedStarted']);
    check(sentLeft.length === 0, `${tag}: no English after sending (${sentLeft.join(' | ') || 'none'})`);
    await shot(p, `agents328-started-${tag}`);
  } catch (e) {
    fail(`${tag}: ${e.message}`);
    await shot(p, `agents328-error-${tag}`).catch(() => undefined);
    console.log(`PAGE TEXT: ${(await p.evaluate(() => document.body.innerText).catch(() => '')).slice(0, 1500).replace(/\s+/g, ' ')}`);
  } finally { await ctx.close(); }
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
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_FULL_AUTO: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_CODE: '1' }, stdio: 'ignore' });
        try {
          await waitUp();
          await runViewport(browser, opts);
        } finally { server.kill(); await new Promise((r) => setTimeout(r, 300)); }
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
