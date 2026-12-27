#!/usr/bin/env node
// Playwright check for sbstndalton/noevia#4500: the search box (Cmd/Ctrl+K, and the same box on the phone) finds a project file by what is written
// in it and opens that file in its project; a server without this search shows nothing of it and is asked once. Offline stub server, made-up content.
//   npm run build && QA_SHOTS=<dir> node qa/v2-file-text-search-4500.cjs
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
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

const project = (id, name, files) => ({ id, name, goal: '', instructions: '', memories: [], chats: [], createdAt: 1, updatedAt: 1, files: files.map((f) => ({ name: f, chars: 900 })) });
const PROJECTS = [
  project('qa-garden', 'Garden', ['tomato-calendar.md', 'notes/spring order.txt', 'seed-invoice-2031.pdf']),
  project('qa-long', 'A project with quite a long name that has to be cut', ['minutes-of-the-allotment-committee-meeting-in-march-with-every-appendix.md']),
];
const ANSWER = { truncated: true, files: [
  { projectId: 'qa-garden', name: 'tomato-calendar.md', excerpt: 'Sow the tomato seeds indoors in the first week of March and keep them warm.' },
  { projectId: 'qa-garden', name: 'notes/spring order.txt', excerpt: '…two bags of compost, twelve canes, tomato food for the greenhouse, and a new watering can because the old one leaks at the handle and drips on everything…' },
  { projectId: 'qa-long', name: PROJECTS[1].files[0].name, excerpt: '…agreed that every tomato plant next to the path is to be moved before the open day.' },
] };
const VIEWS = [[1280, 720], [1440, 900], [390, 844, true], [568, 320, true], [820, 1180, true]];

async function signIn(p) {
  const box = 'textarea[aria-label="Message"]';
  await p.locator(`button:has-text("Use a password instead"), input[autocomplete^="username"], ${box}`).first().waitFor({ timeout: 10000 });
  if (await p.locator(box).count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  const later = p.getByRole('button', { name: 'Set up later' });
  await later.or(p.locator(box)).first().waitFor({ timeout: 10000 });
  if (await later.count()) { await later.click(); await p.locator(box).waitFor({ timeout: 10000 }); }
}

async function run(browser, [width, height, touch], colorScheme, offered) {
  const tag = `${width} ${colorScheme}${offered ? '' : ' without'}`;
  const ctx = await browser.newContext({ viewport: { width, height }, colorScheme, ...(touch ? { isMobile: true, hasTouch: true } : {}) });
  await ctx.addInitScript((s) => localStorage.setItem('noevia.v2.theme', JSON.stringify(s)), colorScheme);
  const p = await ctx.newPage();
  const asked = [], errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.route('**/api/workspace', (r) => r.fulfill({ json: { projects: PROJECTS, freeChats: [] } }));
  await p.route('**/api/chats/search**', (r) => r.fulfill({ json: { chats: [], truncated: false } }));
  await p.route('**/api/workspace/search**', (r) => {
    const q = new URL(r.request().url()).searchParams.get('q');
    asked.push(q);
    return offered ? r.fulfill({ json: q === 'tomato' ? ANSWER : { files: [], truncated: false } }) : r.fulfill({ status: 404, json: { error: 'not found' } });
  });
  await p.route('**/sources/text**', (r) => r.fulfill({ json: { content: 'Made-up spring order.\n\nTwo bags of compost, twelve canes, tomato food for the greenhouse.' } }));
  const shot = async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.waitForTimeout(250); await p.screenshot({ path: path.join(SHOTS, `${name}-${width}-${colorScheme}.png`) }); } };
  try {
    await p.goto(BASE + '/');
    await signIn(p);
    if (width === 390) { await p.locator('main [data-menu-button]').tap(); await p.locator('[role="dialog"]').getByRole('button', { name: 'Search chats' }).tap(); } else await p.keyboard.press('Control+k');
    const input = p.locator('[data-palette-input]');
    await input.waitFor({ timeout: 5000 });
    await input.pressSequentially('tomato', { delay: 25 });
    const files = p.getByRole('group', { name: 'Files in your projects' }).getByRole('option');
    if (!offered) {
      await p.waitForTimeout(700);
      check(await files.count() === 1 && await p.getByTestId('palette-excerpt').count() === 0, `${tag}: only the file whose name matches`);
      await input.fill('compost');
      await p.getByText('Nothing matches “compost”').waitFor({ timeout: 3000 });
      await p.waitForTimeout(500);
      check(asked.length === 1, `${tag}: asked once (${asked.join(', ')})`);
      check(errors.length === 0, `${tag}: no page errors`);
      return;
    }
    await files.nth(2).waitFor({ timeout: 5000 });
    check(asked.join() === 'tomato', `${tag}: one question after the pause (${asked.join(', ')})`);
    check(await files.count() === 3, `${tag}: three files, the one matched both ways once`);
    const fit = await files.evaluateAll((els) => els.map((el) => {
      const r = el.getBoundingClientRect(), x = el.querySelector('[data-testid="palette-excerpt"]'), e = x.getBoundingClientRect(), n = el.querySelector('[data-testid="palette-label"]').getBoundingClientRect();
      return { inside: e.left >= r.left && e.right <= r.right + 0.5 && e.bottom <= r.bottom + 0.5, under: e.top >= n.bottom - 1, aligned: Math.abs(e.left + parseFloat(getComputedStyle(x).paddingLeft) - n.left) < 1.5, lines: Math.round(e.height / parseFloat(getComputedStyle(x).lineHeight)), wide: el.scrollWidth > el.clientWidth + 1, height: r.height };
    }));
    check(fit.every((f) => f.inside && f.under && f.aligned && f.lines <= 2 && !f.wide && (!touch || f.height >= 44)), `${tag}: the words sit under the name, two lines at most, inside a row a finger can hit (${JSON.stringify(fit)})`);
    const marked = await p.locator('[data-testid="palette-excerpt"] mark').evaluateAll((els) => els.map((m) => { const r = m.getBoundingClientRect(), box = m.parentElement.getBoundingClientRect(); return m.textContent === 'tomato' && r.bottom <= box.bottom + 1; }));
    check(marked.length === 3 && marked.every(Boolean), `${tag}: the match is marked and in view in each`);
    check(await p.getByText('There may be more matches. Type more to narrow the search.').isVisible(), `${tag}: says there may be more`);
    check(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${tag}: nothing pushes the page wide`);
    await shot('a-found');
    const second = files.nth(1);
    if (touch) await second.tap(); else { for (let i = 0; i < 12 && await second.getAttribute('aria-selected') !== 'true'; i++) await p.keyboard.press('ArrowDown'); await p.keyboard.press('Enter'); }
    await p.locator('[data-preview-text]').getByText('Two bags of compost').waitFor({ timeout: 6000 });
    check(/#\/projects\/qa-garden\/file\/notes%2Fspring%20order\.txt$/.test(p.url()), `${tag}: the pick opens that file in its project`);
    await shot('b-opened');
    await p.locator('[role="dialog"]').getByRole('button', { name: 'Close', exact: true }).click();
    await p.waitForFunction(() => location.hash === '#/projects/qa-garden', null, { timeout: 3000 });
    check(await p.getByRole('heading', { name: 'Garden' }).first().waitFor({ timeout: 3000 }).then(() => true, () => false) && await p.locator('[data-preview-text]').count() === 0, `${tag}: closing it leaves the project`);
    check(errors.length === 0, `${tag}: no page errors (${errors.join(' | ')})`);
  } catch (e) { check(false, `${tag}: ${e.message.split('\n')[0]}`); await shot('z-failed'); } finally { await ctx.close(); }
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  let browser;
  try {
    for (let i = 0; ; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { if (i > 100) throw new Error('stub server did not start'); } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await run(browser, VIEWS[0], 'light', false);
    await Promise.all(['light', 'dark'].map(async (scheme) => { for (const v of VIEWS) await run(browser, v, scheme, true); }));
  } catch (e) { check(false, `run threw: ${e.message}`); } finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-file-text-search-4500: all checks passed');
  process.exit(failed ? 1 : 0);
})();
