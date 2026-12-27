#!/usr/bin/env node
// Playwright check of the search box (Cmd/Ctrl+K, and the same box on the phone) at 393 and 1280 px: Enter after a new text, "… more chats", archived hits,
// a text that is too long, a very long word, accents written in two signs; and the same long word on the Projects page. Offline stub server, made-up content.
//   npm run build && QA_SHOTS=<dir> node qa/v2-search-swarm.cjs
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

const chat = (id, title, over = {}) => ({ id, title, createdAt: 1, updatedAt: 1, ...over });
const project = (id, name, over = {}) => ({ id, name, goal: '', instructions: '', memories: [], chats: [], files: [], createdAt: 1, updatedAt: 1, ...over });
const WORKSPACE = {
  freeChats: [...Array.from({ length: 14 }, (_, i) => chat(`qa-plan-${i + 1}`, `Garden plan ${i + 1}`)), chat('qa-light', 'Lighthouse story'), chat('qa-bike', 'Repairs'), chat('qa-old', 'Garden plan of last year', { archived: true })],
  projects: [project('qa-zurich', 'Zu\u0308rich flat'), project('qa-shed', 'Garden shed', { archived: true, files: [{ name: 'roof.md', chars: 9 }] })],
};
const LONG = 'tide tables for the north coast '.repeat(8).trim();
const HITS = { petrels: ['qa-light'], 'bicycle gear': ['qa-bike'], [LONG.slice(0, 200).trimEnd()]: ['qa-light'] };
const WORD = 'Donaudampfschifffahrt'.repeat(9);

async function run(browser, width, colorScheme) {
  const touch = width < 600, tag = `${width} ${colorScheme}`;
  const ctx = await browser.newContext({ viewport: { width, height: touch ? 852 : 800 }, colorScheme, ...(touch ? { isMobile: true, hasTouch: true } : {}) });
  await ctx.addInitScript((s) => localStorage.setItem('noevia.v2.theme', JSON.stringify(s)), colorScheme);
  await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  const p = await ctx.newPage();
  const errors = [], asked = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.route('**/api/workspace', (r) => r.fulfill({ json: WORKSPACE }));
  await p.route('**/api/workspace/search**', (r) => r.fulfill({ json: { files: [], truncated: false } }));
  await p.route('**/api/chats/search**', (r) => { const q = new URL(r.request().url()).searchParams.get('q'); asked.push(q); return r.fulfill({ json: { chats: HITS[q] || [], truncated: false } }); });
  const shot = async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.waitForTimeout(250); await p.screenshot({ path: path.join(SHOTS, `${name}-${width}-${colorScheme}.png`) }); } };
  const input = p.locator('[data-palette-input]');
  const group = (name) => p.getByRole('group', { name, exact: true }).getByRole('option');
  const openBox = async () => {
    if (touch) { await p.locator('main [data-menu-button]').first().tap(); await p.locator('[data-phone-menu] [data-rail-search]').tap(); } else await p.keyboard.press('Control+k');
    await input.waitFor({ timeout: 5000 });
  };
  const fits = () => p.evaluate(() => { const box = document.querySelector('[data-palette]').getBoundingClientRect(); return [...document.querySelectorAll('.palette-empty, .palette-note, .palette-row')].every((e) => { const r = document.createRange(); r.selectNodeContents(e); const b = e.matches('.palette-row') ? e.getBoundingClientRect() : r.getBoundingClientRect(); return b.left >= box.left - 0.5 && b.right <= box.right + 0.5; }) && document.documentElement.scrollWidth <= innerWidth; });
  try {
    await p.goto(`${BASE}/ui-v2.html#/chat`);
    await p.locator('textarea[aria-label="Message"]').waitFor({ timeout: 15000 });
    await openBox();

    await input.fill('petrels');
    await group('All chats').getByText('Lighthouse story').waitFor({ timeout: 4000 });
    await input.fill('Bicycle gear');
    await p.keyboard.press('Enter');
    check(!p.url().includes('qa-light') && await input.isVisible(), `${tag}: Enter right after a new text opens nothing of the old one`);
    await group('All chats').getByText('Repairs').waitFor({ timeout: 4000 });
    check(await group('All chats').count() === 1, `${tag}: then the chat of the new text`);

    await input.fill('garden plan');
    const rest = p.getByRole('option', { name: '6 more chats' });
    await rest.waitFor({ timeout: 4000 });
    check(await group('All chats').count() === 9 && await group('Archived').count() === 1, `${tag}: eight chats, the row for the rest, the archived one under its heading`);
    const h = (await rest.boundingBox()).height;
    check(!touch || h >= 44, `${tag}: the row is big enough for a finger (${h})`);
    await rest.scrollIntoViewIfNeeded();
    await shot('a-more');
    if (touch) await rest.tap(); else { for (let i = 0; i < 8; i++) await p.keyboard.press('ArrowDown'); await p.keyboard.press('Enter'); }
    await p.waitForTimeout(150);
    check(await group('All chats').count() === 14 && await rest.count() === 0, `${tag}: all fourteen are listed`);
    check(await input.evaluate((e) => e === document.activeElement), `${tag}: the keyboard stays in the field`);
    await group('Archived').first().scrollIntoViewIfNeeded();
    await shot('b-all-and-archived');
    await input.fill('garden shed');
    await p.waitForTimeout(700);
    check(await group('Archived').count() === 1, `${tag}: an archived project is found`);

    await input.fill(LONG);
    await p.getByText('Only its first 200 characters were searched.').waitFor({ timeout: 4000 });
    await group('All chats').getByText('Lighthouse story').waitFor({ timeout: 4000 });
    check(asked.every((q) => q.length <= 200) && await fits(), `${tag}: a long text is searched by its beginning, and that is said`);
    await shot('c-long-text');

    await input.fill(WORD.slice(0, 180));
    await p.getByText('Nothing matches').waitFor({ timeout: 4000 });
    check(await fits(), `${tag}: a very long word stays inside the box`);
    check(await p.getByText('The text in files of archived projects is not searched.').isVisible(), `${tag}: says what was not searched`);
    await shot('d-long-word');

    await input.fill('Z\u00fcrich');
    await group('Projects').first().waitFor({ timeout: 4000 });
    check(true, `${tag}: an accent written in two signs is found`);
    if (touch) await group('Projects').first().tap(); else await group('Projects').first().click();
    await p.waitForFunction(() => location.hash === '#/projects/qa-zurich', null, { timeout: 4000 });

    await p.goto(`${BASE}/ui-v2.html#/projects`);
    const find = p.locator('main input[aria-label*="earch"]').first();
    await find.waitFor({ timeout: 8000 });
    await find.fill(WORD);
    const line = p.locator('.pgrid p');
    await line.waitFor({ timeout: 4000 });
    const wide = await line.evaluate((e) => [e.scrollWidth, e.clientWidth, document.documentElement.scrollWidth, innerWidth]);
    check(wide[0] <= wide[1] + 1 && wide[2] <= wide[3], `${tag}: the long word wraps on the Projects page (${wide.join(', ')})`);
    await shot('e-projects');
    check(errors.length === 0, `${tag}: no page errors (${errors.join(' | ')})`);
  } catch (e) { check(false, `${tag}: ${e.message.split('\n')[0]}`); await shot('z-failed'); } finally { await ctx.close(); }
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  let browser;
  try {
    for (let i = 0; ; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { if (i > 100) throw new Error('stub server did not start'); } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    for (const width of [393, 1280]) for (const scheme of ['dark', 'light']) await run(browser, width, scheme);
  } catch (e) { check(false, `run threw: ${e.message}`); } finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-search-swarm: all checks passed');
  process.exit(failed ? 1 : 0);
})();
