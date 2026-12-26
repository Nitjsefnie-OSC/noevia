#!/usr/bin/env node
// The Diary as a conversation in a real browser, over the stub server, made-up words only. Phone 320 (German) and 393, tablet 820, computer 1280; black and light.
// Checks: opens on today; his words at once, the box empty again, the answer under them, the end in view above the box; "Saved" and the saved summary behind a tap; the same after a reload;
// a past day with whole answers, "Summary" where there is none, old headings; a thousand words whole in the bubble; the other days and the calendar one tap away and back; nothing sideways; 44 px for a finger.
//   npm run build && QA_SHOTS=<dir> node qa/v2-diary-talk.cjs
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
const H1 = 'Slept badly again. I keep planning the whole year in my head at three in the morning, as if somebody wanted the list by sunrise.';
const A1 = 'At three everything looks due at once. By nine, half of it has quietly gone away, and nobody has done anything in between. So it probably isn’t the year that keeps you up. It’s the hour.';
const S1 = 'It is the hour that keeps him up, not the year: by nine, half of what looked due at three no longer mattered, and nothing had been done in between.';
const H2 = 'Maybe it isn’t the list. On the way to the bakery I noticed I was only calm once I’d stopped deciding things. Perhaps I don’t want a better plan. I want fewer decisions.';
const A2 = 'That’s a different wish from the one you went to bed with. A better plan is still a pile of decisions, only tidier. And you have the proof already: on the walk nothing had been solved, you’d only stopped choosing, and that was enough to be calm.';
const S2 = '“Fewer decisions” is another wish than a better plan, which would only be a tidier pile of them. The walk shows it: nothing was solved there, he had only stopped choosing, and that was enough to be calm. It doesn’t mean that the year needs no plan.';
const LONG = Array.from({ length: 34 }, (_, i) => (i % 9 === 4 ? 'Anyway.' : `${i + 1}. ${'The garden was quiet and I kept walking, thinkng about nothing much, which is rare. '.repeat(1 + (i * 7) % 4).trim()}`)).join('\n\n');
const id = (n) => `00000000-0000-4000-8000-0000000000${String(n).padStart(2, '0')}`;
const day = (n) => new Date(Date.now() - n * 86_400_000).toISOString().slice(0, 10);
const record = (n, on, time, message, content, summary) => ({ id: id(n), day: on, kind: 'capture', save: 'words-first', state: 'complete', message, entryTime: `${on}T${time}:00+00:00`, startedAt: n, words: { state: 'saved' }, answer: { state: 'complete', by: 'companion' }, summary: { state: 'saved', text: summary }, content });
const days = {
  [day(1)]: [{ xid: id(1), time: '09:12', me: H1, assistant: S1 }, { xid: id(2), time: '09:41', me: H2, assistant: S2 }],
  [day(2)]: [{ raw: `### Morning\n\n**Me:** ${H1}\n\n**Claude:** ${S1}\n\n<!-- xid:${id(3)} -->\n` }, { raw: `### Evening\n\n**Me:** ${H2}\n\n**Claude:** ${S2}\n\n<!-- xid:${id(4)} -->\n` }],
  [day(3)]: [{ xid: id(5), time: '19:05', me: LONG, assistant: S1 }],
};
const records = [record(1, day(1), '09:12', H1, A1, S1), record(2, day(1), '09:41', H2, A2, S2), record(5, day(3), '19:05', LONG, A1, S1)];

async function view(browser, { w, h, phone = false, theme, lang = 'en-US' }) {
  const at = `${w}-${theme}${lang === 'en-US' ? '' : `-${lang.slice(0, 2)}`}`, port = takePort(), base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_DIARY_TALK: '1' }, stdio: 'ignore' });
  try {
    for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, timezoneId: 'UTC', locale: lang, colorScheme: theme === 'light' ? 'light' : 'dark', deviceScaleFactor: 2, reducedMotion: 'reduce', ...(phone ? { isMobile: true, hasTouch: true } : {}) });
    await ctx.addInitScript((t) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(t === 'light' ? 'light' : 'dark')); if (t === 'black') localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true })); } catch { /* no storage */ } }, theme);
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    await ctx.request.post(`${base}/api/qa-diary`, { data: { talk: { days, records, next: [{ answer: A1, summary: S1 }, { answer: A2, summary: S2 }] } } });
    const p = await ctx.newPage();
    p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
    if (w === 393) { const cdp = await ctx.newCDPSession(p); await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets: { top: 59, bottom: 34 } }).catch(() => undefined); }
    const shot = async (name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${at}-${name}.png`) }); };
    const box = p.locator('.composer textarea');
    const whole = async (what) => {
      const m = await p.evaluate(() => {
        const view = document.querySelector('.run-talk [data-radix-scroll-area-viewport], .run-talk') ?? document.body;
        const small = [...document.querySelectorAll('[data-diary-talk] button, .top button')].filter((e) => { const r = e.getBoundingClientRect(); return r.width && (r.height < 43.5 || r.width < 43.5); }).map((e) => e.getAttribute('aria-label') || e.textContent.trim());
        return { side: Math.max(document.documentElement.scrollWidth - innerWidth, view.scrollWidth - view.clientWidth), small };
      });
      check(m.side <= 1, `${at}: ${what}: nothing sideways (${m.side})`);
      if (phone) check(m.small.length === 0, `${at}: ${what}: 44 px for a finger ${m.small.join(', ')}`);
    };
    /** The end of the talk stands above the box, not under it. */
    const atEnd = async (what) => {
      const gap = await p.evaluate(() => document.querySelector('.run-foot').getBoundingClientRect().top - [...document.querySelectorAll('.thread > *')].at(-1).getBoundingClientRect().bottom);
      check(gap >= -1, `${at}: ${what}: the end is above the box (${Math.round(gap)} px)`);
    };
    await p.goto(`${base}/ui-v2.html#/diary`); await box.waitFor({ timeout: 15000 }); await p.waitForTimeout(400);
    check(await p.locator('[data-turn]').count() === 0, `${at}: opens on today`); await shot('1-empty'); await whole('empty');
    for (const [n, words] of [H1, H2].entries()) {
      await box.fill(words); await p.locator('.composer [data-control=send]').click();
      await p.locator('.msg-u').nth(n).waitFor();
      check(await p.locator('.msg-u').nth(n).textContent() === words && await box.inputValue() === '', `${at}: his words stand there at once`);
      if (n === 1) { await p.locator('[data-streaming]').waitFor(); await p.waitForTimeout(350); await shot('2-answering'); }
      await p.locator('[data-summary-fold]').nth(n).waitFor({ timeout: 20000 });
    }
    await p.waitForTimeout(300); await shot('3-answered'); await whole('answered'); await atEnd('answered');
    check(await p.locator('[data-saved]').count() === 2 && await p.locator('[data-turn-time]').count() === 2, `${at}: "Saved" and the time under each`);
    await p.locator('[data-summary-fold]').last().click(); check((await p.locator('.dt-summary').textContent()).includes('The walk shows it'), `${at}: a tap shows the saved summary`); await p.waitForTimeout(150); await shot('4-summary'); await atEnd('the opened summary');
    const nameless = await p.evaluate(() => [...document.querySelectorAll('[data-diary-talk] :is(button, textarea), .top button')].filter((e) => !(e.getAttribute('aria-label') || e.textContent.trim() || e.getAttribute('placeholder'))).length);
    check(nameless === 0, `${at}: every button and the box have a name (${nameless} without)`);
    // Keyboard: the menu of a message opens, closes and gives the focus back; the day's title opens the calendar.
    const menu = p.locator('[data-turn-menu]').last(); await menu.focus(); await p.keyboard.press('Enter'); await p.locator('[role=menuitem]').first().waitFor(); await shot('4b-menu'); await p.keyboard.press('Escape');
    // The menu gives it back in a turn of its own after it has gone (Radix, setTimeout 0): looked at for up to a second.
    await p.locator('[role=menu]').waitFor({ state: 'detached' }); let back1 = false; for (let i = 0; i < 20 && !back1; i += 1) { back1 = await menu.evaluate((e) => e === document.activeElement); if (!back1) await p.waitForTimeout(50); }
    check(back1, `${at}: the menu gives the focus back`);
    if (!phone) { const seen = new Set(); await box.focus(); for (let i = 0; i < 40; i += 1) { await p.keyboard.press('Shift+Tab'); seen.add(await p.evaluate(() => { const e = document.activeElement; return ['data-turn-menu', 'data-summary-fold', 'data-day-before', 'data-diary-calendar', 'data-diary-day-title'].find((a) => e.hasAttribute(a)) ?? ''; })); }
      check(['data-turn-menu', 'data-summary-fold', 'data-day-before', 'data-diary-calendar', 'data-diary-day-title'].every((a) => seen.has(a)), `${at}: everything can be reached with Tab`); }
    // Text at twice its size.
    // The sizes are in px, so the root's size moves only the distances: every text is made twice as large itself, as a browser's text zoom does.
    await p.evaluate(() => { const all = [...document.querySelectorAll('body *')].filter((e) => !(e instanceof SVGElement)).map((e) => { const s = getComputedStyle(e); return [e, parseFloat(s.fontSize), parseFloat(s.lineHeight)]; }); for (const [e, size, line] of all) { e.dataset.big = ''; e.style.fontSize = `${size * 2}px`; if (line) e.style.lineHeight = `${line * 2}px`; } });
    check(parseFloat(await p.locator('.msg-u').last().evaluate((e) => getComputedStyle(e).fontSize)) >= 28, `${at}: the text really is twice as large`); await p.waitForTimeout(250); await shot('4c-large'); await whole('large text');
    await p.locator('.run-talk').evaluate((e) => { const v = e.querySelector('[data-radix-scroll-area-viewport]') ?? e; v.scrollTop = 0; }); await p.waitForTimeout(150); await shot('4d-large-top');
    await p.evaluate(() => { for (const e of document.querySelectorAll('[data-big]')) { e.style.fontSize = ''; e.style.lineHeight = ''; } }); await p.waitForTimeout(150);
    await p.reload(); await p.locator('.msg-u').nth(1).waitFor(); await p.waitForTimeout(400);
    check((await p.locator('[data-role=assistant]').allTextContents()).every((x, i) => x.includes([A1, A2][i].slice(0, 60))), `${at}: whole answers after a reload`); await shot('5-reloaded'); await atEnd('reloaded');
    if (w === 393 && theme === 'black') {
      // The model works for somebody else: said quietly under his words, with Stop; then not free the whole time.
      await ctx.request.post(`${base}/api/qa-diary`, { data: { talk: { next: [{ busyMs: 4000, fail: { code: 'busyModel' } }] } } });
      await box.fill(H1); await p.locator('.composer [data-control=send]').click(); await p.locator('[data-model-busy]').waitFor(); await box.fill('And while I wait, I go on writing.'); await p.waitForTimeout(300);
      check(await p.locator('[data-turn]').last().locator('[data-saved]').count() === 1 && await p.locator('.composer').getByRole('button', { name: /stop/i }).count() === 1, `${at}: the model is busy: "Saved", and Stop`); await shot('5d-model-busy'); await whole('the model is busy'); await atEnd('the model is busy');
      await p.locator('[data-no-answer=busyModel]').waitFor({ timeout: 15000 }); check(await box.inputValue() === 'And while I wait, I go on writing.', `${at}: and what he writes meanwhile stays in the box`); await p.waitForTimeout(200); await shot('5e-model-was-busy'); await whole('the model was busy'); await box.fill('');
      const folds = await p.locator('[data-summary-fold]').count(); await p.locator('[data-no-answer=busyModel] button').click(); await p.locator('[data-summary-fold]').nth(folds).waitFor({ timeout: 20000 }); check(await p.locator('[data-no-answer]').count() === 0, `${at}: Try again gets the answer`);
    }
    // A missing summary, and words that were refused: both said, his words there, never "Saved" for what is not.
    await ctx.request.post(`${base}/api/qa-diary`, { data: { talk: { next: [{ answer: A1, summary: null }, { refuse: { status: 403, code: 'diaryLocked' } }] } } });
    await box.fill(H1); await p.locator('.composer [data-control=send]').click(); await p.locator('[data-summary-failed]').waitFor({ timeout: 20000 }); await p.waitForTimeout(300); await shot('5b-missing-summary'); await whole('a missing summary');
    await box.fill(H2); await p.locator('.composer [data-control=send]').click(); await p.locator('[data-not-saved=locked]').waitFor(); await p.waitForTimeout(300); await shot('5c-not-saved'); await whole('not saved yet'); await atEnd('not saved yet');
    const again = await p.locator('[data-diary-talk]').getByRole('button', { name: /^\s*(Try again|Erneut versuchen)\s*$/ }).evaluateAll((all) => all.map((e) => e.closest('[data-not-saved], [data-no-answer], [data-stopped], .dt-note')?.outerHTML.slice(0, 60) ?? '?'));
    check(again.length === 1, `${at}: one Try again, for the unsaved words (${again.length}) ${again.join(' ')}`);
    check(await p.locator('[data-turn]').last().locator('[data-saved]').count() === 0 && await p.locator('.msg-u').last().textContent() === H2, `${at}: refused: his words stand there, without "Saved"`);
    await p.locator('.run-talk').evaluate((e) => { const v = e.querySelector('[data-radix-scroll-area-viewport]') ?? e; v.scrollTop = 0; }); await p.waitForTimeout(150);
    await p.locator('[data-day-before]').click(); await p.locator('[data-diary-go-on]').waitFor(); await p.waitForTimeout(300); await shot('6-yesterday'); await whole('yesterday');
    check(await p.locator('[data-summary]').count() === 0, `${at}: yesterday has its whole answers`);
    const back = async () => { await p.locator('.run-talk').evaluate((e) => { const v = e.querySelector('[data-radix-scroll-area-viewport]') ?? e; v.scrollTop = 0; }); await p.waitForTimeout(150); await p.locator('[data-day-before]').click(); };
    await back(); await p.locator('[data-summary]').nth(1).waitFor(); await shot('7-old-day'); await whole('an old day');
    await back(); await p.waitForFunction((n) => document.querySelector('.msg-u')?.textContent.length === n, LONG.length); await p.waitForTimeout(300); await shot('8-long-end'); await atEnd('a thousand words');
    await p.locator('.run-talk').evaluate((e) => { const v = e.querySelector('[data-radix-scroll-area-viewport]') ?? e; v.scrollTop = 0; }); await p.waitForTimeout(200); await shot('9-long-top'); await whole('a thousand words');
    check(await p.locator('.msg-u').evaluate((e) => e.scrollHeight - e.clientHeight <= 1 && getComputedStyle(e).overflow !== 'hidden'), `${at}: a thousand words stand whole in the bubble`);
    await p.locator('[data-diary-day-title]').first().click(); await p.locator('.journal-days').waitFor(); await p.waitForTimeout(300); await shot('10-calendar');
    await p.locator('[data-back-talk]').click(); await p.locator('[data-diary-talk]').waitFor(); check(true, `${at}: the calendar, and back to the conversation`);
    await ctx.close();
  } finally { server.kill(); }
}
(async () => {
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(VIEWS.map((v) => view(browser, v).catch((e) => check(false, `${v.w}-${v.theme}: ${e.message.split('\n').slice(0, 3).join(' ')}`)))); } finally { await browser.close(); }
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})();
