#!/usr/bin/env node
// The Diary opens with the place to write, the month under it. Real browser over the stub server, made-up words only.
// Phone 320 and 393, tablet 820, computer 1280; black and light; German at 320. Checks: the whole box is in view on opening, the month under it, nothing sideways,
// the month does not jump while the day is read, a day chosen there and the way back, unsaved words, a long day scrolls inside its box, 44 px for a finger.
//   npm run build && QA_SHOTS=<dir> node qa/v2-diary-first.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const VIEWS = [
  { w: 393, h: 852, phone: true, theme: 'black' }, { w: 393, h: 852, phone: true, theme: 'light' }, { w: 320, h: 568, phone: true, theme: 'black', lang: 'de-DE' },
  { w: 820, h: 1180, phone: true, theme: 'light' }, { w: 1280, h: 800, theme: 'black' }, { w: 1280, h: 800, theme: 'light' },
];
const BOX = '#diary-entry-box';

(async () => {
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    await Promise.all(VIEWS.map(async ({ w, h, phone = false, theme, lang = 'en-GB' }) => {
      const at = `${w}-${theme}${lang === 'en-GB' ? '' : `-${lang.slice(0, 2)}`}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, timezoneId: 'UTC', locale: lang, colorScheme: theme === 'light' ? 'light' : 'dark', deviceScaleFactor: 2, reducedMotion: 'reduce', ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.addInitScript((t) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(t === 'light' ? 'light' : 'dark')); if (t === 'black') localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true })); } catch { /* none */ } }, theme);
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      if (w === 393) { const cdp = await ctx.newCDPSession(p); await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets: { top: 59, bottom: 34 } }).catch(() => undefined); }
      const shot = async (name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${at}-${name}.png`) }); };
      // Made-up days of this month, and a long one for later. The day's own file is slow, so that its arrival can be watched.
      const today = new Date().toISOString().slice(0, 10), month = today.slice(0, 7);
      let long = '', slow = 700; const asked = [], wrote = [];
      const past = Array.from({ length: Number(today.slice(8)) - 1 }, (_, i) => `${month}-${String(i + 1).padStart(2, '0')}`);
      const log = past.filter((_, i) => i % 3 !== 1).map((d, i) => `# ${d}\n\n${'Made-up words about a quiet garden. '.repeat(1 + ((i * 5) % 13))}\n`).join('\n');
      await p.route(/\/api\/diary\/source$/, (r) => r.fulfill({ json: { source: 'made up', months: [{ id: month, label: month }] } }));
      await p.route(/\/api\/diary\/today\?month=/, (r) => r.fulfill({ json: { todayLog: r.request().url().endsWith(month) ? log : '', standing: '' } }));
      await p.route(/\/api\/diary\/file$/, async (r) => {
        const b = r.request().postDataJSON(); if (r.request().method() !== 'POST') { wrote.push(b.path); await r.fulfill({ status: 500, json: { error: 'no' } }); return; }
        asked.push(b.path); await new Promise((d) => setTimeout(d, slow));
        const day = b.path.slice(8, 18), text = day === today ? long : `# ${day}\n\nMade-up words about a quiet garden.\n`;
        await r.fulfill({ json: { path: b.path, content: text || null, version: text ? 'v1' : null } });
      });
      const open = async () => { await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html#/diary`); };
      const top = (sel) => p.locator(sel).first().evaluate((e) => e.getBoundingClientRect().top);

      await open(); await p.locator('.journal-days').waitFor({ timeout: 15000 });
      const before = (await p.locator(BOX).count()) === 0 ? await top('.journal-view') : null;
      await p.locator(BOX).waitFor({ timeout: 15000 }); const after = await top('.journal-view');
      check(before !== null && Math.abs(after - before) <= 24, `${at}: the month stays where it is when the day has been read (${before} to ${after})`);
      await p.waitForTimeout(400); await shot('1-opened');
      const m = await p.evaluate((box) => {
        const r = (e) => { const x = e.getBoundingClientRect(); return { top: x.top, bottom: x.bottom, height: x.height }; };
        const bar = document.querySelector('[data-phone-tabs]')?.getBoundingClientRect();
        return { card: r(document.querySelector(box).closest('.dcomp')), box: r(document.querySelector(box)), grid: r(document.querySelector('.journal-days')), floor: bar ? bar.top : innerHeight, side: document.documentElement.scrollWidth - innerWidth,
          small: [...document.querySelectorAll('[data-diary-writing] button, .journal-view button, .journal-days button')].filter((e) => e.getBoundingClientRect().height < 43.5).map((e) => `${e.textContent.trim()} ${Math.round(e.getBoundingClientRect().height)}`) };
      }, BOX);
      check(m.card.top > 0 && m.card.bottom <= m.floor, `${at}: the whole box is in view on opening (${Math.round(m.card.top)} to ${Math.round(m.card.bottom)} of ${Math.round(m.floor)})`);
      check(m.grid.top > m.card.bottom, `${at}: the month stands under it`);
      check(m.side <= 0, `${at}: nothing sideways (${m.side})`);
      if (phone) check(m.small.length === 0, `${at}: 44 px for a finger (${m.small.join(', ') || 'all'})`);

      await p.locator(BOX).fill('Made-up words, not saved yet.');
      await p.locator('[data-journal-list]').click(); await p.waitForTimeout(200); await shot('2-list');
      check(await p.locator(BOX).inputValue() === 'Made-up words, not saved yet.', `${at}: unsaved words stay when the view changes`);
      await p.locator('.journal-view button').first().click(); await p.locator('.journal-days').waitFor();
      const day = past[past.length - 2];
      if (day) {
        await p.locator(`[data-day="${day}"]`).click(); await p.locator('[data-diary-notes]').waitFor(); await p.waitForTimeout(300); await shot('3-day');
        const d = await p.evaluate(() => { const y = (s) => document.querySelector(s).getBoundingClientRect(); const bar = document.querySelector('[data-phone-tabs]')?.getBoundingClientRect(); return { back: y('[data-back-month]').top, notes: y('[data-diary-notes]').top, floor: bar ? bar.top : innerHeight }; });
        check(d.back >= 0 && d.back < d.notes && d.notes < d.floor, `${at}: the chosen day is in view, the way back above it (${JSON.stringify(d)})`);
        const rows = await p.evaluate(() => { const y = (s) => document.querySelector(s).getBoundingClientRect(); return { date: y('[data-diary-writing] h2').top, word: y('[data-diary-note="0"]').top, edit: y('[data-diary-writing] button[aria-label*="1"]'), layout: y('[data-diary-layout]') }; });
        check(rows.edit.top < rows.layout.bottom && rows.layout.top < rows.edit.bottom && rows.edit.height >= (phone ? 43.5 : 24), `${at}: Edit stands in the row of the layout`);
        check(rows.word - rows.date <= 170, `${at}: the first word comes soon after the date (${Math.round(rows.word - rows.date)} px)`);
        await p.locator('[data-back-month]').click(); await p.locator(BOX).waitFor(); await p.waitForTimeout(300);
        const b = await p.evaluate(() => { const e = document.activeElement, r = e.getBoundingClientRect(), bar = document.querySelector('[data-phone-tabs]')?.getBoundingClientRect(); return { day: e.dataset.day, top: r.top, bottom: r.bottom, floor: bar ? bar.top : innerHeight }; });
        check(b.day === day && b.top >= 0 && b.bottom <= b.floor + 1, `${at}: back in the month that day has the focus and is in view (${JSON.stringify(b)})`); await shot('4-back');
        check(await p.locator(BOX).inputValue() === 'Made-up words, not saved yet.', `${at}: and today still has its unsaved words`);
      }
      // A half-made note edit whose note has changed since: his words stand beside it, the note as it is now.
      const toToday = async () => { await p.locator(`[data-day="${today}"]`).click(); await p.locator('[data-diary-notes]').waitFor(); };
      await toToday(); await p.locator('[data-diary-writing] button[aria-label*="1"]').click(); await p.locator('[data-diary-note="0"] textarea').fill('Made-up half of a thought.');
      await p.locator('[data-back-month]').click(); await p.locator(BOX).fill('Made-up words, and newer ones.'); await toToday(); await p.locator('[data-diary-kept]').waitFor(); await p.waitForTimeout(200); await shot('6-kept');
      const k = await p.evaluate(() => ({ side: document.documentElement.scrollWidth - innerWidth, words: document.querySelector('[data-diary-kept]').textContent.includes('half of a thought'), note: document.querySelector('[data-diary-note="0"]').textContent.includes('newer ones'), open: document.querySelectorAll('[data-diary-note] textarea').length, low: Math.min(...[...document.querySelectorAll('[data-diary-kept] button')].map((e) => e.getBoundingClientRect().height)) }));
      check(k.side <= 0 && k.words && k.note && k.open === 0 && (!phone || k.low >= 43.5), `${at}: an old edit is shown beside the newer note, not over it (${JSON.stringify(k)})`);
      check(wrote.length === 0 && asked.filter((x) => x.includes(today)).length <= 2, `${at}: nothing was written, today was read only when it opened (${asked.length} reads)`);

      // Half-made words of a past day: offered in the month, and an edit again after the page was read anew.
      p.on('dialog', (d) => d.accept());
      await p.locator('[data-diary-kept] button').last().click(); await p.locator('[data-back-month]').click(); await p.locator('.journal-days').waitFor();
      if (day) {
        await p.locator(`[data-day="${day}"]`).click(); await p.locator('[data-diary-writing] button[aria-label*="1"]').click(); await p.locator('[data-diary-note="0"] textarea').fill('Made-up words, half changed.');
        await open(); const row = p.locator('[data-diary-writing] [role="note"]').filter({ has: p.locator('button') }).first(); await row.waitFor(); await p.locator(BOX).waitFor(); await p.waitForTimeout(300); await shot('7-offered');
        const o = await p.evaluate(() => ({ side: document.documentElement.scrollWidth - innerWidth, low: Math.min(...[...document.querySelectorAll('[data-diary-writing] [role="note"] button')].map((e) => e.getBoundingClientRect().height)) }));
        check(o.side <= 0 && (!phone || o.low >= 43.5), `${at}: a day with half-made words is offered after a reload (${JSON.stringify(o)})`);
        await row.locator('button').first().click(); await p.locator('[data-diary-note="0"] textarea').waitFor();
        check(await p.locator('[data-diary-note="0"] textarea').inputValue() === 'Made-up words, half changed.' && wrote.length === 0, `${at}: and it is an edit again, with his words`); await shot('8-continued');
      }
      await p.evaluate(() => sessionStorage.clear()); slow = 0;
      long = `# ${today}\n\n${Array.from({ length: 60 }, (_, i) => `Made-up line ${i + 1} about a quiet garden.`).join('\n')}\n`;
      await open(); await p.locator(BOX).waitFor(); await p.waitForTimeout(400); await shot('5-long');
      const l = await p.locator(BOX).evaluate((e) => ({ inside: e.scrollHeight > e.clientHeight + 4, tall: e.clientHeight, page: innerHeight, save: Math.round(e.closest('.dcomp').querySelector('.btn.ink').getBoundingClientRect().bottom), floor: Math.round(document.querySelector('[data-phone-tabs]')?.getBoundingClientRect().top ?? innerHeight) }));
      check(l.inside && l.tall <= l.page * 0.46, `${at}: a long day scrolls inside its box (${JSON.stringify(l)})`);
      if (h > 600) check(l.save <= l.floor, `${at}: and Save stays in view under it (${l.save} of ${l.floor})`);
      await ctx.close();
    }));
  } catch (e) { failed += 1; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(`failed ${failed}`); process.exit(failed ? 1 : 0);
})();
