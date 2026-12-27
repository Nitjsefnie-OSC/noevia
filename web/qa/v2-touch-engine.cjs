#!/usr/bin/env node
// Browser check (phones, touch): every button in the message box row and the page bar owns its own tap area of at least 44x44 px, no two
// overlap, and Engine is always the last thing in the bar, at the same place on every page, with its name showing.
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
const SIZES = [{ width: 390, height: 844 }, { width: 320, height: 640 }, { width: 568, height: 320 }];
const PAGES = ['chat', 'agents', 'projects', 'diary', 'settings'];

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); } };

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 15000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(800); }
}

/** The boxes a finger can hit: each visible button's own box, grown by an absolutely placed ::after if it has one. */
const boxes = (p, sel) => p.evaluate((s) => [...document.querySelectorAll(s)].filter((e) => e.getClientRects().length).map((e) => {
  const r = e.getBoundingClientRect(); const a = getComputedStyle(e, '::after');
  const grow = a.content !== 'none' && a.position === 'absolute' ? Math.max(0, -parseFloat(a.top) || 0) : 0;
  return { name: e.getAttribute('aria-label') || e.textContent.trim(), l: r.left - grow, r: r.right + grow, t: r.top - grow, b: r.bottom + grow };
}), sel);

function judge(list, where) {
  check(list.length > 0, `${where}: found buttons`);
  for (const b of list) check(b.r - b.l >= 43.5 && b.b - b.t >= 43.5, `${where}: "${b.name}" is at least 44x44 (${Math.round(b.r - b.l)}x${Math.round(b.b - b.t)})`);
  for (let i = 0; i < list.length; i++) for (let j = i + 1; j < list.length; j++) {
    const w = Math.min(list[i].r, list[j].r) - Math.max(list[i].l, list[j].l); const h = Math.min(list[i].b, list[j].b) - Math.max(list[i].t, list[j].t);
    if (w > 0.5 && h > 0.5) check(false, `${where}: "${list[i].name}" and "${list[j].name}" overlap by ${w.toFixed(1)} px`);
  }
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
    for (const size of SIZES) {
      const tag = `${size.width}x${size.height}`;
      const ctx = await browser.newContext({ viewport: size, isMobile: true, hasTouch: true, colorScheme: 'dark' });
      const p = await ctx.newPage();
      const errors = []; p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(`${BASE}/`); await signIn(p);
      await p.goto(`${BASE}/#/chat`); await p.locator('.composer textarea').waitFor(); await p.waitForTimeout(500);
      judge(await boxes(p, '.composer .comp-row button'), `${tag} empty message`);
      const face = await p.evaluate(() => { const c = getComputedStyle(document.querySelector('.composer .send')); return `${c.backgroundClip} ${c.borderTopWidth}`; });
      check(face === 'padding-box 4px', `${tag}: Send draws its smaller face while it waits for text (${face})`);
      await shot(p, `${tag}-chat-empty`);
      await p.locator('.composer textarea').fill('Hello there'); await p.waitForTimeout(150);
      judge(await boxes(p, '.composer .comp-row button'), `${tag} typed message`);
      await shot(p, `${tag}-chat-typed`);
      await p.locator('[data-control="send"]').tap(); await p.waitForTimeout(1800);
      judge(await boxes(p, '.top[data-mobile] button'), `${tag} chat bar`);
      await shot(p, `${tag}-chat-thread`);
      const at = [];
      for (const page of ['thread', ...PAGES]) {
        if (page !== 'thread') { await p.goto(`${BASE}/#/${page}`); await p.waitForTimeout(700); }
        const e = await p.evaluate(() => {
          const top = [...document.querySelectorAll('.top[data-mobile]')].find((e) => e.getClientRects().length); const b = top?.querySelector('[data-engine-entry] button'); if (!b) return null;
          const r = b.getBoundingClientRect(); return { right: Math.round(r.right), y: Math.round(r.top + r.height / 2), text: b.textContent.trim(), last: top.lastElementChild.hasAttribute('data-engine-entry'), wide: document.documentElement.scrollWidth > innerWidth };
        });
        check(!!e, `${tag} ${page}: Engine is in the bar`); if (!e) continue;
        check(e.last, `${tag} ${page}: Engine is last`); check(e.text === 'Models', `${tag} ${page}: its name shows ("${e.text}")`);
        check(!e.wide, `${tag} ${page}: nothing scrolls sideways`); at.push(`${e.right},${e.y}`);
        await shot(p, `${tag}-${page}`);
      }
      check(new Set(at).size === 1, `${tag}: Engine stays in one place on every page (${[...new Set(at)].join(' | ')})`);
      check(!errors.length, `${tag}: no page errors ${errors.join('; ')}`);
      await ctx.close();
    }
  } finally { await browser?.close(); server.kill(); }
  console.log(failed ? `${failed} FAILED` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
