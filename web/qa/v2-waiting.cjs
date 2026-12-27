#!/usr/bin/env node
// "Waiting for you" in a real browser over the stub server, with made-up projects and tasks: the line above every page and the page it opens. Phone 320 and 390 with
// touch, on its side, tablet, computer 1280 and 1440; black, dark and light; English and German. Checks: one line on top of every page and whole, 44 px for a finger,
// nothing sideways, no answer in the list, a row opens the original card, an answer there takes the row away, no page error.
//   npm run build && QA_SHOTS=<dir> node qa/v2-waiting.cjs
'use strict';
const { steady } = require('./steady.cjs');
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

const now = Date.now();
const code = (id, projectName, title, approvalAction, min) => ({ id, projectId: 'proj-qa1', projectName, title, status: 'waiting_approval', stage: null, updatedAt: now - min * 60000, approvalAction });
const CODE = [
  code('w1', 'Garden site', 'Add a dark mode switch to the top bar and remember the choice', 'edit_file', 3), code('w2', 'Recipe box', 'Update the search library', 'execute_command', 1),
  { ...code('w3', 'Bike log', 'Export all rides as a table', null, 9), status: 'running' },
];
const run = (id, title, channel) => ({ id, title, channel, state: 'needs-input', bucket: 'needs-you', kind: 'task', trigger: 'manual', createdAt: now - 240000, elapsedMs: 240000, archived: false });
const RUNS = [run('w4', 'Collect the opening hours of the three nurseries nearby', 'garden')];

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const open = async ({ w, h, phone = false, touch = phone, theme, lang = 'en-GB' }) => {
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, locale: lang, colorScheme: theme === 'light' ? 'light' : 'dark', deviceScaleFactor: touch ? 2 : 1, reducedMotion: 'reduce', ...(touch ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      const go = async (hash, wait) => {
        await p.goto('about:blank'); await p.goto(`${BASE}/ui-v2.html${hash}`); await p.locator(wait).first().waitFor({ state: 'visible', timeout: 15000 });
        await p.evaluate((t) => { const d = document.documentElement.dataset; d.theme = t === 'light' ? 'light' : 'dark'; if (t === 'black') d.oled = 'on'; else delete d.oled; }, theme);
        await p.waitForTimeout(500);
      };
      return { ctx, p, go };
    };
    const VIEWS = [
      { w: 390, h: 844, phone: true, theme: 'black' }, { w: 390, h: 844, phone: true, theme: 'light' }, { w: 320, h: 640, phone: true, theme: 'dark', lang: 'de-DE' }, { w: 568, h: 320, phone: true, theme: 'black' },
      { w: 820, h: 1180, touch: true, theme: 'light' }, { w: 1440, h: 900, theme: 'black' }, { w: 1280, h: 720, theme: 'light' }, { w: 1280, h: 720, theme: 'dark', lang: 'de-DE' },
    ];
    for (let i = 0; i < VIEWS.length; i += 4) await Promise.all(VIEWS.slice(i, i + 4).map(async (v) => {
      const { w, h, phone = false, touch = phone, theme, lang = 'en-GB' } = v;
      const at = `${w}-${theme}${lang === 'en-GB' ? '' : `-${lang.slice(0, 2)}`}`;
      const { ctx, p, go } = await open(v);
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      let lists = { code: CODE, runs: RUNS, status: 200 };
      await p.route(/\/api\/code\/active$/, (r) => r.fulfill(lists.status === 200 ? { json: { tasks: lists.code, total: lists.code.length } } : { status: lists.status, json: { error: 'x' } }));
      await p.route(/\/api\/code\/tasks$/, (r) => r.fulfill({ json: { tasks: lists.code, total: lists.code.length } }));
      await p.route(/\/api\/agents\/runs\?.*state=needs-input/, (r) => r.fulfill({ json: { runs: lists.runs } }));
      const shot = async (name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${at}-${name}.png`) }); };
      const measure = async (what) => {
        const m = await p.evaluate(() => {
          const line = document.querySelector('[data-waiting-line]'); const main = document.querySelector('main').getBoundingClientRect(); const r = line?.getBoundingClientRect(); const words = line?.querySelector('span');
          const small = [...document.querySelectorAll('[data-waiting-line], [data-waiting-page] :is(a, button)')].filter((e) => e.getBoundingClientRect().height < 43.5).map((e) => e.textContent.slice(0, 20));
          return { side: document.documentElement.scrollWidth - document.documentElement.clientWidth, top: r ? r.top - main.top : null, wide: r ? Math.abs(r.width - main.width) : null, edge: r ? Math.round(main.right - r.right) : null, width: r ? Math.round(r.width) : null, cut: words ? words.scrollWidth > words.clientWidth + 1 : false, small };
        });
        check(m.side <= 0, `${at} ${what}: nothing sideways (${m.side})`);
        if (touch) check(m.small.length === 0, `${at} ${what}: 44 px for a finger (${m.small.join(', ') || 'all'})`);
        return m;
      };
      for (const [name, hash, wait] of [['chat', '#/chat', '.composer'], ['projects', '#/projects', 'main h1'], ['make', '#/make', 'main h1'], ['diary', '#/diary', 'main'], ['agents', '#/agents/tasks', 'main h2']]) {
        await go(hash, wait); await p.locator('[data-waiting-line]').waitFor({ state: 'visible', timeout: 8000 }); const m = await measure(name);
        const low = h <= 480;
        check(m.top === 0 && (low ? m.edge === 0 && m.width === 44 : m.wide < 1 && !m.cut) && (await p.locator('[data-waiting-line]').count()) === 1, `${at} ${name}: one line, ${low ? 'upright at the edge' : 'on top, whole'} (${JSON.stringify(m)})`);
        if (name !== 'make') await shot(`line-${name}`);
      }
      check((await p.locator('[data-waiting-line]').getAttribute('data-waiting-line')) === '3', `${at}: three things, the one that runs is not one of them`);
      if (!phone && lang === 'en-GB') { await p.locator('[data-waiting-line]').focus(); await shot('line-focus'); }
      await p.locator('[data-waiting-line]').click(); await p.locator('[data-waiting-item]').first().waitFor(); await p.waitForTimeout(400); await shot('page'); await measure('the page');
      check((await p.locator('[data-waiting-item]').count()) === 3 && (await p.locator('[data-waiting-line]').count()) === 0, `${at}: three rows and no line`);
      const fit = await p.evaluate(() => { const range = document.createRange(); range.selectNodeContents(document.querySelector('header.top .title')); const only = [...document.querySelectorAll('[data-waiting-page] > p')].pop().getBoundingClientRect(); return { off: Math.round(range.getBoundingClientRect().left - only.left), cut: [...document.querySelectorAll('.waiting-about')].some((e) => e.scrollWidth > e.clientWidth + 1)}; });
      if (!phone) check(Math.abs(fit.off) <= 1, `${at}: the words stand under the page's name (${fit.off})`);
      check(!fit.cut, `${at}: the place and the kind are whole`);
      check((await p.locator('[data-waiting-page] button').count()) === 0, `${at}: no answer in the list`);
      check((await p.evaluate(() => document.activeElement?.tagName)) === 'H1', `${at}: the focus is on the page's name`);
      if (phone) { await p.locator('.back-btn').click(); await p.waitForTimeout(200); check((await p.evaluate(() => location.hash)) === '#/agents/tasks', `${at}: Back goes where he was`); }
      // Code's own list says what waits in Code; the line above it only the rest.
      await go('#/code', 'main'); await p.locator('[data-need="waiting"] [data-task-id]').first().waitFor({ state: 'attached', timeout: 10000 }); await p.waitForTimeout(300); await shot('code'); await measure('Code');
      const list = await p.evaluate(() => ({ rows: document.querySelectorAll('[data-need="waiting"] [data-task-id]').length, seen: !document.querySelector('[data-need="waiting"]').closest('[inert]'), line: document.querySelector('[data-waiting-line]')?.dataset.waitingLine }));
      check(list.rows === 2 && list.line === (list.seen ? '1' : '3'), `${at}: nothing is said twice in Code (${JSON.stringify(list)})`);
      lists = { code: [CODE[2]], runs: [], status: 200 };
      await go('#/waiting', '.waiting-none'); await shot('none'); await measure('nothing waits');
      await go('#/chat', '.composer'); check((await p.locator('[data-waiting-line]').count()) === 0, `${at}: nothing waits, no line`);
      lists = { code: [], runs: [], status: 500 };
      await go('#/waiting', '[data-waiting-page] [role="alert"]'); await shot('failed'); await measure('a failed read');
      await ctx.close();
    }));

    // The tab as Novie, which is how he has it: the line on her (locked) page and on Earlier tasks.
    const herPort = takePort();
    const hers = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(herPort)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_NOVIE_TAB: '1' }, stdio: 'ignore' });
    try {
      const base = `http://127.0.0.1:${herPort}`;
      for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
      for (const phone of [true, false]) {
        const at = `Novie, ${phone ? 'phone' : 'computer'}`;
        const ctx = await browser.newContext({ viewport: phone ? { width: 390, height: 844 } : { width: 1440, height: 900 }, locale: 'en-GB', colorScheme: 'dark', deviceScaleFactor: phone ? 2 : 1, reducedMotion: 'reduce', ...(phone ? { isMobile: true, hasTouch: true } : {}) });
        await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // without the focus she asks for nothing
        await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
        const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
        for (const [name, hash, wait] of [['novie', '#/agents', '[data-novie-tab]'], ['earlier', '#/agents/tasks', 'main [data-waiting-line]']]) {
          await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html${hash}`); await p.locator(wait).first().waitFor({ timeout: 20000 }); await p.locator('[data-waiting-line]').waitFor({ timeout: 8000 }); await p.waitForTimeout(500);
          const m = await p.evaluate(() => { const l = document.querySelector('[data-waiting-line]').getBoundingClientRect(); const main = document.querySelector('main').getBoundingClientRect(); return { top: Math.round(l.top - main.top), h: Math.round(l.height), side: document.documentElement.scrollWidth - innerWidth }; });
          check(m.top === 0 && m.h >= 44 && m.side <= 0, `${at}: the line is on top of ${name} (${JSON.stringify(m)})`);
          if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `${phone ? '390' : '1440'}-${name}.png`) });
        }
        await ctx.close();
      }
    } finally { hers.kill(); }

    // The stub's own lists, from the line to an answer on the original card.
    const { p, go, ctx } = await open({ w: 390, h: 844, phone: true, theme: 'black' });
    await go('#/chat', '[data-waiting-line]');
    const before = Number(await p.locator('[data-waiting-line]').getAttribute('data-waiting-line'));
    await p.locator('[data-waiting-line]').tap(); const mine = p.locator('[data-waiting-item="agents/qa-pelican-pending"]'); await mine.waitFor(); await mine.tap();
    const card = p.locator('[data-run-approval-card]'); await card.waitFor({ timeout: 10000 });
    check(/write pelican-notes\.md/.test(await card.innerText()), 'a row opens the run with its whole card');
    if (SHOTS) await p.screenshot({ path: path.join(SHOTS, 'card.png') });
    await (await steady(card.locator('[data-agent-action="deny"]'))).tap();
    await p.waitForFunction((n) => Number(document.querySelector('[data-waiting-line]')?.dataset.waitingLine ?? 0) === n, before - 1, { timeout: 6000 }).then(() => check(true, `answered on the card: ${before} became ${before - 1}`), () => check(false, 'the line did not follow the answer'));
    await ctx.close();
  } catch (e) { check(false, `stopped: ${e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})();
