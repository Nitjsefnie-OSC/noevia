#!/usr/bin/env node
// Browser check: on a phone (390x844, touch) the new-chat screen used to collapse while the message box had focus (#3565). A tap on
// a button there blurred the box first, the screen jumped back before the tap ended and the click landed on empty space: Send did nothing the first
// time. Every button on that screen must answer its FIRST tap with the box focused: Send, a suggestion, Tools and attach. The box itself never moves.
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
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
/** Until the box, the starters and what has the focus stand still: five looks in a row are the same. False after four seconds: then something never comes to rest. */
async function rests(p) {
  const look = () => p.evaluate(() => JSON.stringify([...document.querySelectorAll('.home-box, .composer, .suggest button, [data-home-docked]')].map((e) => { const r = e.getBoundingClientRect(); return [r.top, r.height, e.scrollTop].map(Math.round); })));
  let was = await look();
  for (let same = 0, end = Date.now() + 4000; Date.now() < end;) { await p.waitForTimeout(40); const now = await look(); same = now === was ? same + 1 : 0; was = now; if (same >= 5) return true; }
  return false;
}
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  // The stub may already know this browser: only sign in when the sign-in screen is what came up.
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 15000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

/** A fresh phone on the new-chat screen with the message box tapped and (optionally) a message typed. */
async function phone(browser, scheme, typed, base = BASE) {
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: scheme });
  const p = await ctx.newPage();
  const seen = { errors: [], sends: [] };
  p.on('pageerror', (e) => seen.errors.push(e.message));
  p.on('request', (r) => { if (r.method() === 'POST' && new URL(r.url()).pathname === '/api/chat') seen.sends.push(r.postDataJSON()); });
  await p.goto(base + '/');
  await p.waitForTimeout(600);
  await signIn(p);
  const box = p.locator('textarea');
  await box.waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(400);
  const row = () => p.evaluate(() => Math.round(document.querySelector('.composer .comp-row').getBoundingClientRect().bottom));
  seen.rest = await row();
  await box.tap();
  await p.waitForTimeout(250);
  seen.focused = await row();
  if (typed) await p.keyboard.type(typed);
  await p.waitForTimeout(250);
  return { ctx, p, seen };
}

/** Taps the element once and reports whether the click reached it and whether it moved under the finger. */
async function tapOnce(p, locator) {
  const handle = await locator.elementHandle();
  await handle.evaluate((el) => {
    window.__tap = { down: null, click: null, onTarget: false };
    document.addEventListener('pointerdown', () => { window.__tap.down = Math.round(el.getBoundingClientRect().top); }, { capture: true, once: true });
    document.addEventListener('click', (e) => { window.__tap.click = Math.round(el.getBoundingClientRect().top); window.__tap.onTarget = el.contains(e.target); }, { capture: true, once: true });
  });
  const b = await handle.boundingBox();
  await p.touchscreen.tap(b.x + b.width / 2, b.y + b.height / 2);
  await p.waitForTimeout(600);
  return p.evaluate(() => window.__tap);
}

const landed = (t) => `down=${t.down} click=${t.click} onTarget=${t.onTarget}`;

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1' }, stdio: 'ignore' });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });

    for (const scheme of ['light', 'dark']) {
      const { ctx, p, seen } = await phone(browser, scheme, 'QA first tap');
      const typedAt = await p.evaluate(() => ({ row: Math.round(document.querySelector('.composer .comp-row').getBoundingClientRect().bottom), greeting: getComputedStyle(document.querySelector('h1')).display }));
      check(seen.rest === seen.focused && seen.focused === typedAt.row, `${scheme}: the message box stays put from rest to focus to typing (${seen.rest}, ${seen.focused}, ${typedAt.row})`);
      check(typedAt.greeting !== 'none', `${scheme}: the greeting no longer vanishes on focus`);
      await shot(p, `send-1-typed-390-${scheme}`);
      const t = await tapOnce(p, p.getByRole('button', { name: 'Send', exact: true }));
      check(t.onTarget && t.down === t.click, `${scheme}: Send stays under the finger (${landed(t)})`);
      check(seen.sends.length === 1 && seen.sends[0].message === 'QA first tap', `${scheme}: ONE tap on Send sends the message once (sends=${seen.sends.length})`);
      const sentAt = await p.evaluate(() => Math.round(document.querySelector('.composer .comp-row').getBoundingClientRect().bottom));
      check(Math.abs(sentAt - seen.rest) <= 1, `${scheme}: and it is in the same place after sending (${seen.rest} -> ${sentAt})`);
      await shot(p, `send-2-after-one-tap-390-${scheme}`);
      check(seen.errors.length === 0, `${scheme}: no page errors (${seen.errors.join(' | ') || 'none'})`);
      await ctx.close();
    }

    {
      const { ctx, p, seen } = await phone(browser, 'light', '');
      const suggestion = p.locator('ul li button').first();
      const t = await tapOnce(p, suggestion);
      check(t.onTarget && seen.sends.length === 1, `a suggestion answers its first tap with the box focused (${landed(t)}, sends=${seen.sends.length})`);
      await ctx.close();
    }

    {
      const { ctx, p } = await phone(browser, 'light', '');
      const t = await tapOnce(p, p.locator('.composer button[aria-label="Tools"], .composer button:has-text("Tools")').first());
      const open = await p.locator('[role="dialog"]').first().isVisible().catch(() => false);
      check(t.onTarget && open, `Tools opens on its first tap (${landed(t)}, open=${open})`);
      await ctx.close();
    }

    // The box rests on the tab bar on every screen, and a starter reached with the keyboard is never behind it: at rest, with a long draft, and with the
    // "engine is down" line above the box. Where the box leaves less room than a starter is tall, all of that room must be used.
    const downPort = takePort();
    const down = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(downPort)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', QA_INFERENCE_DOWN: '1' }, stdio: 'ignore' });
    try {
      for (let i = 0; i < 100; i++) { try { if ((await fetch(`http://127.0.0.1:${downPort}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
      for (const state of ['at rest', 'long draft', 'engine down', 'engine down, long draft', 'attachments, long draft']) for (const [w, h] of [[390, 844], [390, 460], [320, 640], [320, 400], [568, 320], [667, 375]]) {
        const { ctx, p } = await phone(browser, 'dark', '', state.startsWith('engine down') ? `http://127.0.0.1:${downPort}` : BASE);
        await p.setViewportSize({ width: w, height: h });
        if (state.startsWith('attachments')) {
          await p.locator('input[type="file"]').first().setInputFiles([1, 2, 3].map((n) => ({ name: `qa-note-${n}.txt`, mimeType: 'text/plain', buffer: Buffer.from('made-up text') })));
          await p.waitForFunction(() => [1, 2, 3].every((n) => document.querySelector('.home-box').textContent.includes(`qa-note-${n}`)), null, { timeout: 10000 });
        }
        if (state.endsWith('long draft')) await p.locator('textarea').fill(Array.from({ length: 14 }, (_, i) => `Line ${i + 1} of a long first message`).join('\n'));
        if (state.startsWith('engine down')) await p.waitForFunction(() => document.querySelector('.home-box').children.length > 1, null, { timeout: 15000 });
        await p.waitForTimeout(350); check(await rests(p), `${w}x${h} ${state}: the page comes to rest`);
        const gap = await p.evaluate(() => Math.round(Math.min(document.querySelector('[data-home-docked]').getBoundingClientRect().bottom, document.querySelector('.tabbar')?.getBoundingClientRect().top ?? Infinity) - document.querySelector('.composer').getBoundingClientRect().bottom));
        check(gap >= 0 && gap <= 12, `${w}x${h} ${state}: the box sits at the bottom (${gap} px under it)`);
        if (state.endsWith('long draft')) {
          const send = await p.evaluate(() => { const b = document.querySelector('[data-control="send"]').getBoundingClientRect(); return { bottom: Math.round(b.bottom), hit: !!document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2)?.closest('[data-control="send"]') }; });
          check(send.hit && send.bottom <= h, `${w}x${h} ${state}: Send is in view and answers (${JSON.stringify(send)})`);
        }
        const n = await p.locator('.suggest button').count(); const seen = [];
        // The first one also from wherever the page may stand: who writes while the files still find their place has been taken further down by the browser.
        for (const i of [...Array(n).keys(), ...(state === 'attachments, long draft' ? Array.from({ length: 13 }, (_, k) => -15 * k - 1) : [])]) {
          if (i < 0) await p.evaluate((y) => { document.activeElement.blur(); document.querySelector('[data-home-docked]').scrollTop = y; }, -i - 1);
          await p.locator('.suggest button').nth(Math.max(0, i)).focus(); await p.waitForTimeout(120); if (!await rests(p)) check(false, `${w}x${h} ${state}: starter ${i < 0 ? `1 from ${-i - 1} px` : i + 1} and the box come to rest`);
          seen.push(await p.evaluate(() => { const b = document.activeElement.getBoundingClientRect(); const top = Math.max(document.querySelector('[data-home-docked]').getBoundingClientRect().top, document.querySelector('.top')?.getBoundingClientRect().bottom ?? 0); const box = document.querySelector('.home-box').getBoundingClientRect().top; return { in: Math.round(Math.min(b.bottom, box) - Math.max(b.top, top)), could: Math.round(Math.min(b.height, box - top)) }; }));
        }
        check(n >= 3 && seen.every((x) => x.in >= x.could - 1), `${w}x${h} ${state}: a focused starter is in view (${seen.map((x) => `${x.in}/${x.could}`).join(', ')} px)`);
        await ctx.close();
      }
    } finally { down.kill(); }

    for (const [w, h] of [[390, 460], [320, 640], [568, 320]]) {
      // Little height (keyboard up, a small phone, a phone on its side) and a long message: Send is in view and nothing scrolls sideways.
      const { ctx, p } = await phone(browser, 'dark', '');
      await p.setViewportSize({ width: w, height: h }); await p.waitForTimeout(300);
      await shot(p, `home-${w}x${h}`);
      await p.locator('textarea').fill(Array.from({ length: 14 }, (_, i) => `Line ${i + 1} of a long first message`).join('\n')); await p.waitForTimeout(300);
      const s = await p.evaluate(() => { const b = document.querySelector('[data-control="send"]').getBoundingClientRect(); const c = document.querySelector('.composer').getBoundingClientRect(); const x = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2); return { bottom: Math.round(b.bottom), top: Math.round(c.top), hit: !!x?.closest('[data-control="send"]'), wide: document.documentElement.scrollWidth > innerWidth }; });
      check(s.hit && s.bottom <= h && s.top >= 0 && !s.wide, `${w}x${h}: with a long message Send is in view and answers (${JSON.stringify(s)})`);
      await shot(p, `long-${w}x${h}`);
      await ctx.close();
    }

    {
      // Turning the phone (across the 768 px line both ways): the box in use stays in use with its caret, an unused one is left alone, an open sheet stays.
      const turn = async (p, w, h) => { await p.setViewportSize({ width: w, height: h }); await p.waitForTimeout(400); };
      const where = (p) => p.evaluate(() => ({ focus: document.activeElement?.tagName, caret: document.activeElement?.selectionStart ?? null, text: document.querySelector('textarea')?.value }));
      const busy = await phone(browser, 'dark', 'half a thought');
      await busy.p.evaluate(() => { const b = document.querySelector('textarea'); b.setSelectionRange(4, 4); window.__box = b; });
      for (const [w, h] of [[844, 390], [390, 844]]) {
        await turn(busy.p, w, h); const s = await where(busy.p);
        check(s.focus === 'TEXTAREA' && s.caret === 4 && s.text === 'half a thought' && await busy.p.evaluate(() => window.__box === document.querySelector('textarea')), `turned to ${w}x${h}: the same box keeps focus and caret (${JSON.stringify(s)})`);
      }
      await busy.ctx.close();

      const sent = await phone(browser, 'dark', 'QA then turn');
      await tapOnce(sent.p, sent.p.getByRole('button', { name: 'Send', exact: true }));
      await sent.p.locator('[data-role="user"]').first().waitFor({ state: 'visible', timeout: 10000 });
      await sent.p.evaluate(() => document.activeElement?.blur()); await turn(sent.p, 844, 390);
      check((await where(sent.p)).focus !== 'TEXTAREA', 'after Send, turning the phone does not jump into the reply box');
      await sent.ctx.close();

      const enter = await phone(browser, 'dark', 'QA by suggestion');
      await tapOnce(enter.p, enter.p.locator('ul li button').first());
      await enter.p.locator('[data-role="user"]').first().waitFor({ state: 'visible', timeout: 10000 });
      const before = (await where(enter.p)).focus; await turn(enter.p, 844, 390);
      check((await where(enter.p)).focus === before, `after a starter, turning the phone leaves focus where it was (${before})`);
      await enter.ctx.close();

      const sheet = await phone(browser, 'dark', '');
      await tapOnce(sheet.p, sheet.p.locator('.composer button[aria-label="Tools"], .composer button:has-text("Tools")').first());
      await turn(sheet.p, 844, 390);
      check(await sheet.p.locator('[role="dialog"]').first().isVisible().catch(() => false), 'an open Tools sheet stays open when the phone turns');
      await sheet.ctx.close();
    }

    {
      const { ctx, p } = await phone(browser, 'light', '');
      const chooser = p.waitForEvent('filechooser', { timeout: 4000 }).then(() => true, () => false);
      const t = await tapOnce(p, p.locator('button[aria-label^="Attach"]'));
      check(t.onTarget && await chooser, `attach opens the file chooser on the first tap (${landed(t)})`);
      await ctx.close();
    }

    {
      // Tapping the empty background still dismisses the keyboard: the box loses focus.
      const { ctx, p } = await phone(browser, 'light', '');
      const empty = { x: 195, y: 120 };
      const clear = await p.evaluate(({ x, y }) => !document.elementFromPoint(x, y)?.closest('button, a, nav, textarea'), empty);
      check(clear, 'the empty-space tap point has no control under it');
      await p.touchscreen.tap(empty.x, empty.y);
      await p.waitForTimeout(400);
      const state = await p.evaluate(() => ({ focused: document.activeElement?.tagName, greeting: getComputedStyle(document.querySelector('h1')).display }));
      check(state.focused !== 'TEXTAREA' && state.greeting !== 'none', `a tap on empty space still leaves the box (focus=${state.focused}, greeting=${state.greeting})`);
      await ctx.close();
    }
  } catch (e) {
    check(false, `playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2 phone send tap: all checks passed');
  process.exit(failed ? 1 : 0);
})();
