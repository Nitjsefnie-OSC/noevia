#!/usr/bin/env node
// A project's boxes in a real browser, against the built app and the synthetic stub server (made-up content only):
//   - "not saved yet" has a line of its own on a computer, in two languages, and no button leaves the card;
//   - a very long project name ends with "…" in the bar;
//   - two files whose names differ in the last letters only can be told apart;
//   - unsaved words of both boxes are there after another page; the browser asks before a reload, and only while there are some.
//   npm run build && QA_SHOTS=<dir> node qa/v2-project-boxes.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const PORT = takePort(), BASE = `http://127.0.0.1:${PORT}`;
const NAME = `A made-up project with a verylongnameverylongname ${'verylongname'.repeat(5)} end`;
const FILES = ['a-made-up-note-about-dinner.txt', 'a-made-up-note-about-dinner (2).txt'];

let failed = 0, passed = 0;
const check = (ok, what, seen) => { if (ok) passed++; else failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${what}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };

async function sizes(browser, { name, locale = 'en-GB', ...opts }) {
  const ctx = await browser.newContext({ timezoneId: 'UTC', locale, colorScheme: 'dark', ...opts });
  try {
    await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    const set = await ctx.request.post(`${BASE}/api/projects/proj-qa1/config`, { data: { name: NAME, instructions: 'Old text', memories: ['One', 'Two'], files: FILES.map((n) => ({ name: n, chars: 1200 })) } });
    if (set.status() !== 200) throw new Error(`config ${set.status()}`);
    const p = await ctx.newPage();
    const shot = async (what) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}-${what}.png`) }); } };
    p.on('pageerror', (e) => check(false, `${name}: page error ${e.message}`));
    const asked = [];
    p.on('dialog', (d) => { asked.push(d.type()); void d.accept(); });
    const box = p.locator('[data-project-instructions] textarea');
    const ready = async () => { await p.locator('[data-project-instructions]').waitFor({ timeout: 15000 }); await p.waitForTimeout(600); };
    await p.goto(`${BASE}/ui-v2.html#/projects/proj-qa1`);
    await ready();

    const files = await p.evaluate(() => [...document.querySelectorAll('[data-file-name]')].map((e) => {
      const r = document.createRange(); r.selectNodeContents(e);
      const w = r.getBoundingClientRect(), b = e.getBoundingClientRect(), li = e.closest('li').getBoundingClientRect();
      return { text: e.textContent, whole: w.right <= b.right + 1 && w.bottom <= li.bottom + 1 && e.scrollWidth <= e.clientWidth + 1 };
    }));
    check(FILES.every((f) => files.some((x) => x.text === f && x.whole)), `${name}: both files show their whole name`, files);

    const title = await p.evaluate(() => {
      const e = document.querySelector('[data-project-title]'); if (!e || !e.getClientRects().length) return null;
      const s = getComputedStyle(e), r = e.getBoundingClientRect(), bar = e.closest('.title').getBoundingClientRect();
      return { cut: e.scrollWidth > e.clientWidth, dots: s.textOverflow === 'ellipsis' && s.overflowX === 'hidden', inside: r.right <= bar.right + 1, width: Math.round(r.width) };
    });
    check(!!title && title.cut && title.dots && title.inside && title.width > 40, `${name}: the long name ends with "…" in the bar`, title);
    await shot('project');

    if (!await box.count()) await p.locator('[data-project-instructions] button[aria-expanded]').click();
    await box.fill('New words');
    await p.locator('[data-slot="card"]:has(button svg.lucide-pencil) button:has(svg.lucide-pencil)').first().click();
    const memory = p.locator('[data-slot="card"]:has([data-memory-unsaved]) textarea');
    await memory.fill('One\nTwo\nThree');
    const facts = () => p.evaluate(() => [document.querySelector('[data-project-instructions] [role="status"]'), document.querySelector('[data-memory-unsaved]')].map((e) => {
      const card = e.closest('[data-slot="card"]').getBoundingClientRect(), r = document.createRange(); r.selectNodeContents(e);
      // On a phone the row that folds the card is as wide as the card itself; every other button keeps its distance.
      const out = [...e.closest('[data-slot="card"]').querySelectorAll('button')].filter((x) => x.getClientRects().length && x.getBoundingClientRect().right > card.right + (x.hasAttribute('aria-expanded') ? 1 : -8)).length;
      return { text: e.textContent, share: Math.round((100 * e.getBoundingClientRect().width) / card.width), lines: Math.round(r.getBoundingClientRect().height / parseFloat(getComputedStyle(e).lineHeight)), out };
    }));
    const said = await facts();
    check(said.every((s) => s.text && s.share >= 80 && s.lines <= 2 && s.out === 0), `${name}: "not saved yet" has its own line in both cards, and every button is inside`, said);
    await p.locator('[data-project-instructions]').scrollIntoViewIfNeeded();
    await shot('unsaved');

    await p.evaluate(() => { location.hash = '#/projects'; });
    await p.locator('[data-project-card]').first().waitFor();
    await p.evaluate(() => { location.hash = '#/projects/proj-qa1'; });
    await ready();
    check(await box.inputValue() === 'New words' && await memory.inputValue() === 'One\nTwo\nThree', `${name}: after another page both boxes have his words`);
    check((await facts()).every((s) => s.text), `${name}: and say that they are not saved`);
    await memory.scrollIntoViewIfNeeded();
    await shot('back');
    check(await p.evaluate(() => !/New words|Three/.test(JSON.stringify([{ ...localStorage }, { ...sessionStorage }]))), `${name}: nothing of it is on the device`);
    await p.reload();
    await ready();
    check(asked.join() === 'beforeunload', `${name}: the browser asks before a reload`, asked);
    await p.reload();
    await ready();
    check(asked.length === 1, `${name}: and doesn't when there is nothing to lose`, asked);
    check(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${name}: nothing sideways`);
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); } finally { await ctx.close(); }
}

(async () => {
  const stub = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: ['ignore', 'ignore', 'inherit'] });
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => { setTimeout(r, 100); }); }
    const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const size of [
      { name: '1280x800', viewport: { width: 1280, height: 800 } }, { name: '1280x800-de', viewport: { width: 1280, height: 800 }, locale: 'de-DE' }, { name: '1920x1080', viewport: { width: 1920, height: 1080 } },
      { name: '820x1180', viewport: { width: 820, height: 1180 }, hasTouch: true }, { name: '390x844', viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true },
    ]) await sizes(browser, size);
    await browser.close();
  } finally { stub.kill(); }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
