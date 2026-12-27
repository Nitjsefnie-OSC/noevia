#!/usr/bin/env node
// Phone tab bars and the project's Instructions card. Playwright with touch against the built app and the synthetic stub server (made-up content only).
//   - every row of tabs on a phone (project library, project page) is flat over the whole width, at least 44 px high, with a short line under the
//     open tab; where the words do not fit it scrolls sideways and the open tab is in view; arrow keys still move between tabs;
//   - Instructions on a phone: one row while there are none, opened in place; Save only with a change; closing it or leaving the page loses nothing;
//   - the end of the page scrolls clear of the bottom bar, and Save clears a short (keyboard) screen;
//   - at 1440 the capsule and the open box are as they were.
//   npm run build && QA_SHOTS=<dir> node qa/v2-phone-tabs.cjs      (QA_SHOTS_ONLY=1: pictures without checks, for an older build given in QA_DIST)
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const ONLY = process.env.QA_SHOTS_ONLY === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, m) => { if (ONLY) return; if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
};

async function startStub(port, env) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, ...env }, stdio: ['ignore', 'ignore', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`http://127.0.0.1:${port}/api/ready`)).status < 500) return server; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  server.kill();
  throw new Error('stub server did not start');
}

const IPHONE = { viewport: { width: 393, height: 852 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true };
const PROJECT = '#/projects/proj-qa1';
const BOX = '[data-project-instructions] textarea';
const TEXT = 'Suggest dinners for four, ready in half an hour.\nNo nuts.\nAlways finish with a shopping list.';

async function open(browser, base, opts) {
  const ctx = await browser.newContext({ timezoneId: 'UTC', locale: 'en-GB', ...opts });
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  // With nothing saved the app opens dark whatever the system says, so the theme is chosen here.
  await ctx.addInitScript((theme) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(theme)); } catch { /* about:blank */ } }, opts.colorScheme || 'dark');
  const p = await ctx.newPage();
  p.on('pageerror', (e) => check(false, `page error: ${e.message}`));
  // The iPhone's top and bottom strips, where this Chromium can pretend to have them.
  if (opts.isMobile) { const cdp = await ctx.newCDPSession(p); await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets: { top: 59, bottom: 34 } }).catch(() => undefined); }
  return { ctx, p };
}
const goTo = async (p, base, hash, wait) => { await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html${hash}`); await p.locator(wait).first().waitFor({ state: 'visible', timeout: 15000 }); await p.waitForTimeout(700); };
const config = (ctx, base, data) => ctx.request.post(`${base}/api/projects/proj-qa1/config`, { data });

const barFacts = (p) => p.evaluate(() => {
  const list = [...document.querySelectorAll('[data-slot="tabs-list"]')].find((e) => e.getClientRects().length);
  const r = list.getBoundingClientRect();
  const tabs = [...list.querySelectorAll('[role="tab"]')];
  const on = tabs.find((t) => t.getAttribute('aria-selected') === 'true');
  const o = on.getBoundingClientRect();
  const line = getComputedStyle(on, '::after');
  return { left: r.left, right: window.innerWidth - r.right, bg: getComputedStyle(list).backgroundColor, role: list.getAttribute('role'), heights: tabs.map((t) => Math.round(t.getBoundingClientRect().height)),
    widths: tabs.map((t) => Math.round(t.getBoundingClientRect().width)), clipped: tabs.filter((t) => t.scrollWidth > t.clientWidth + 1).length, overflow: list.scrollWidth - list.clientWidth, more: list.dataset.more || '',
    onIn: o.left >= r.left - 1 && o.right <= r.right + 1, line: `${line.width} ${line.height}`, sideways: document.documentElement.scrollWidth > window.innerWidth + 1 };
});
const flat = (f, tag) => {
  check(f.role === 'tablist' && Math.abs(f.left - 16) <= 1 && Math.abs(f.right - 16) <= 1 && f.bg === 'rgba(0, 0, 0, 0)', `${tag}: the bar is flat and fills the page (${f.left}/${f.right}, ${f.bg})`);
  check(f.heights.every((h) => h >= 44), `${tag}: every tab is at least 44 px high (${f.heights})`);
  check(f.clipped === 0 && !f.sideways, `${tag}: no word is cut and the page does not move sideways`);
  check(f.line === '24px 2px', `${tag}: a short line under the open tab (${f.line})`);
  check(f.onIn, `${tag}: the open tab is in view`);
};
/** Scrolls the page to its end and says how far the last thing on it stays above the bottom bar (or the edge of the screen when there is no bar). */
const endGap = async (p) => {
  const r = await p.evaluate(async () => {
    const views = [...document.querySelectorAll('[data-slot="scroll-area-viewport"]')].filter((v) => v.getClientRects().length);
    const view = views.find((v) => v.querySelector('[data-project-instructions]'));
    view.scrollTop = view.scrollHeight;
    const asked = view.scrollTop;
    await new Promise((done) => setTimeout(done, 200));
    const bar = document.querySelector('nav[data-phone-tabs]');
    const floor = bar ? bar.getBoundingClientRect().top : window.innerHeight;
    const all = [...view.querySelectorAll('[data-column] :is(button, a, p, [data-slot="card"])')].filter((e) => e.getClientRects().length && !e.closest('.sr-only'));
    const last = all.reduce((x, e) => (e.getBoundingClientRect().bottom > x.getBoundingClientRect().bottom ? e : x));
    return { gap: Math.round(floor - last.getBoundingClientRect().bottom), asked, at: view.scrollTop, height: view.scrollHeight, room: view.clientHeight, floor, last: `${last.tagName} ${last.textContent.slice(0, 40)}`, views: views.map((v) => `${v.querySelector('[data-column]') ? 'column ' : ''}${v.scrollHeight}/${v.clientHeight}`) };
  });
  console.log(`page end: ${JSON.stringify(r)}`);
  return r.at < r.asked ? -1 : r.gap;
};

async function phone(browser, base, colorScheme) {
  const { ctx, p } = await open(browser, base, { ...IPHONE, colorScheme });
  const tag = `phone-${colorScheme}`;
  await config(ctx, base, { name: 'Weeknight dinners', goal: 'Meal ideas and shopping lists', instructions: '' });
  await goTo(p, base, '#/projects', '[data-slot="tabs-list"]');
  await shot(p, `${tag}-library`);
  if (!ONLY) {
    const f = await barFacts(p);
    flat(f, `${tag} library`);
    check(f.overflow <= 0 && Math.max(...f.widths) - Math.min(...f.widths) <= 1, `${tag} library: equal shares (${f.widths})`);
  }

  await goTo(p, base, PROJECT, '[data-project-instructions], textarea[aria-label="Project instructions"]');
  await shot(p, `${tag}-project`);
  if (ONLY) { await ctx.close(); return; }
  const card = p.locator('[data-project-instructions]');
  const row = card.locator('button[aria-expanded]');
  check((await row.innerText()).replace(/\s+/g, ' ') === 'Instructions None yet' && await p.locator(BOX).count() === 0, `${tag}: no instructions: one quiet row`);
  const h = await card.evaluate((e) => Math.round(e.getBoundingClientRect().height));
  check(h >= 44 && h <= 64 && (await row.boundingBox()).height >= 44, `${tag}: the row is ${h} px high`);
  check(await card.getByRole('button', { name: 'Save instructions' }).count() === 0, `${tag}: no Save while there is nothing to save`);
  check(await endGap(p) >= 16, `${tag}: the end of the project page clears the bottom bar`);
  await shot(p, `${tag}-project-end`);
  await row.tap();
  await p.locator(BOX).waitFor();
  await card.scrollIntoViewIfNeeded();
  await p.waitForTimeout(300);
  await shot(p, `${tag}-instructions-open`);
  check(await row.getAttribute('aria-expanded') === 'true' && await card.getByRole('button', { name: 'Save instructions' }).count() === 0, `${tag}: open, and still no Save`);

  await p.locator(BOX).tap();
  await p.locator(BOX).fill(TEXT);
  const save = card.getByRole('button', { name: 'Save instructions' });
  await save.waitFor();
  // The on-screen keyboard takes the lower part of the screen away.
  await p.setViewportSize({ width: 393, height: 480 });
  await p.waitForTimeout(700);
  const s = await save.boundingBox();
  check(s.y >= 59 && s.y + s.height <= 480, `${tag}: Save is on screen above the keyboard (${Math.round(s.y)} to ${Math.round(s.y + s.height)} of 480)`);
  await shot(p, `${tag}-instructions-keyboard`);
  check(await endGap(p) >= 16, `${tag}: the end of the page clears the edge with the keyboard open`);
  await p.setViewportSize(IPHONE.viewport);
  await p.waitForTimeout(400);
  await row.scrollIntoViewIfNeeded();
  await row.tap();
  check(await p.locator(BOX).count() === 0 && (await row.innerText()).includes('not saved yet'), `${tag}: closed with unsaved words, and the row says so`);
  await shot(p, `${tag}-instructions-closed-unsaved`);
  await p.evaluate(() => { location.hash = '#/projects'; });
  await p.locator('[data-project-card]').first().waitFor();
  await p.evaluate((x) => { location.hash = x; }, PROJECT);
  await p.locator(BOX).waitFor();
  check(await p.locator(BOX).inputValue() === TEXT, `${tag}: leaving the page and coming back keeps the unsaved words, opened`);
  await save.scrollIntoViewIfNeeded();
  await save.tap();
  await card.getByText('Saved.').waitFor();
  check(await save.count() === 0, `${tag}: saved: Save goes away`);
  await shot(p, `${tag}-instructions-saved`);
  await row.tap();
  await p.waitForTimeout(250);
  const preview = card.locator('[data-instructions-preview]');
  check((await preview.innerText()).startsWith('Suggest dinners') && (await preview.boundingBox()).height <= 46, `${tag}: closed: its first lines, two at most`);
  await shot(p, `${tag}-instructions-text`);
  // Another device changes them while words here are not saved yet.
  await row.tap();
  await p.locator(BOX).fill('Suggest dinners for two.');
  await config(ctx, base, { instructions: 'Suggest dinners for six.\nOne of them eats no fish.' });
  await save.tap();
  const changed = card.locator('[data-instructions-changed]');
  await changed.waitFor();
  await changed.scrollIntoViewIfNeeded();
  await p.waitForTimeout(300);
  check((await changed.innerText()).includes('One of them eats no fish.') && await save.count() === 0, `${tag}: newer instructions from another device are shown and not written over`);
  check(await changed.locator('button').evaluateAll((e) => e.every((b) => { const r = b.getBoundingClientRect(); return r.height >= 44 && r.right <= window.innerWidth; })), `${tag}: both choices fit and are at least 44 px high`);
  await shot(p, `${tag}-instructions-changed`);
  await changed.getByRole('button', { name: 'Use the new text' }).tap();
  check((await p.locator(BOX).inputValue()).startsWith('Suggest dinners for six.') && await changed.count() === 0, `${tag}: the new text is taken`);
  await ctx.close();
}

/** All three tabs a project can have, in German on the smallest phone and with large text: the row scrolls, the open tab is in view, the card's buttons fit. */
async function wideWords(browser, base) {
  for (const [name, opts, zoom] of [['de-320', { viewport: { width: 320, height: 568 }, locale: 'de-DE' }], ['large-text', { viewport: { width: 390, height: 844 }, locale: 'de-DE' }, true]]) {
    const { ctx, p } = await open(browser, base, { ...IPHONE, colorScheme: 'dark', ...opts });
    await goTo(p, base, PROJECT, '[role="tab"]:nth-child(3)');
    if (zoom) { await p.addStyleTag({ content: '[role="tab"] { font-size: 30px !important }' }); await p.setViewportSize({ width: 389, height: 844 }); await p.waitForTimeout(400); }
    await p.locator('[role="tab"]').first().focus();
    await p.keyboard.press('End');
    await p.waitForTimeout(500);
    const f = await barFacts(p);
    flat(f, name);
    check(await p.locator('[role="tab"]').last().getAttribute('aria-selected') === 'true', `${name}: the End key opens the last tab`);
    if (zoom) check(f.overflow > 0 && f.more === 'start', `${name}: the row scrolls sideways and stands at its last tab (${f.overflow}, ${f.more})`);
    await shot(p, `${name}-tabs`);
    await p.locator('[role="tab"]').first().tap();
    await p.locator('[data-project-instructions] button[aria-expanded]').tap();
    await p.locator(BOX).fill(`${name} x`);
    await p.waitForTimeout(300);
    check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1 && [...document.querySelectorAll('[data-project-instructions] button')].every((b) => { const r = b.getBoundingClientRect(); return r.height >= 44 && r.right <= window.innerWidth; })), `${name}: the Instructions buttons fit`);
    await shot(p, `${name}-instructions`);
    await ctx.close();
  }
}

async function computer(browser, base, colorScheme) {
  const { ctx, p } = await open(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme });
  const tag = `computer-${colorScheme}`;
  await goTo(p, base, '#/projects', '[data-slot="tabs-list"]');
  await shot(p, `${tag}-library`);
  if (!ONLY) {
    const f = await barFacts(p);
    check(f.bg !== 'rgba(0, 0, 0, 0)' && f.right > 300 && f.heights.every((x) => x === 32) && f.line.startsWith('auto'), `${tag}: the capsule is as it was (${JSON.stringify(f)})`);
  }
  await goTo(p, base, PROJECT, 'textarea[aria-label="Project instructions"]');
  await shot(p, `${tag}-project`);
  check(await p.locator(BOX).count() === 1 && await p.locator('[data-project-instructions] button[aria-expanded]').count() === 0, `${tag}: the instructions box is always there`);
  check(await p.getByRole('button', { name: 'Save instructions' }).isDisabled(), `${tag}: Save is there, off until something changes`);
  await ctx.close();
}

/** With a second tab above the project: it works and the words survive a visit to it. Code has none here: it is a place of its own. */
async function withTabs(browser, base) {
  const { ctx, p } = await open(browser, base, { ...IPHONE, colorScheme: 'dark' });
  await config(ctx, base, { name: 'Weeknight dinners', goal: 'Meal ideas and shopping lists', instructions: '' });
  await goTo(p, base, PROJECT, '[data-slot="tabs-list"]');
  await shot(p, 'phone-dark-project-with-tabs');
  if (!ONLY) {
    flat(await barFacts(p), 'project with tabs');
    check(await p.locator('[role="tab"]').count() === 2, 'project with tabs: Overview and Research, no Code');
    await p.locator('[data-project-instructions] button[aria-expanded]').tap();
    await p.locator(BOX).fill('Half typed');
    await p.locator('[role="tab"]').nth(1).tap();
    await p.waitForTimeout(500);
    check(await p.locator(BOX).count() === 0, 'project with tabs: the second tab opens');
    await p.locator('[role="tab"]').first().tap();
    await p.locator(BOX).waitFor();
    check(await p.locator(BOX).inputValue() === 'Half typed', 'project with tabs: a visit there keeps the unsaved words');
  }
  await ctx.close();
}

/** The other sizes the UI gates name: a phone on its side, a tablet and a small computer window. */
async function otherSizes(browser, base) {
  for (const [name, opts] of [['568x320', { ...IPHONE, viewport: { width: 568, height: 320 } }], ['820x1180', { viewport: { width: 820, height: 1180 }, hasTouch: true }], ['1280x720', { viewport: { width: 1280, height: 720 } }]]) {
    const { ctx, p } = await open(browser, base, { ...opts, colorScheme: 'dark' });
    await goTo(p, base, PROJECT, '[data-project-instructions]');
    check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${name}: nothing sideways`);
    await shot(p, `size-${name}`);
    await ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}: run npm run build first`); process.exit(1); }
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const run = async (port, env, fns) => {
    const server = await startStub(port, env);
    try { for (const fn of fns) await fn(`http://127.0.0.1:${port}`).catch((e) => { failed++; console.log(`FAIL: ${e.stack || e.message}`); }); } finally { server.kill(); }
  };
  await run(takePort(), {}, [(b) => phone(browser, b, 'dark'), (b) => phone(browser, b, 'light'), (b) => computer(browser, b, 'dark'), (b) => computer(browser, b, 'light'), ...(ONLY ? [] : [(b) => otherSizes(browser, b)])]);
  await run(takePort(), { QA_CODE: '1', QA_RESEARCH: '1' }, [(b) => withTabs(browser, b)]);
  if (!ONLY) await run(takePort(), { QA_CODE: '1', QA_RESEARCH: '1', QA_BROWSER: '1' }, [(b) => wideWords(browser, b)]);
  await browser.close();
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
