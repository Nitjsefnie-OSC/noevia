#!/usr/bin/env node
// The Code page while an answer keeps growing: a move up by his hand always wins, also one of 2 px, by wheel, finger and key; without one the page follows. And the way down to
// what goes on below covers no line. What the browser moves by itself (a taller window, a shorter talk) is no move of his, and a push down at the end takes the following up
// again. A real browser over the stub server, made-up task. Phone 320 and 393, computer 1280.
//   npm run build && node qa/v2-code-scroll.cjs
'use strict';
const path = require('node:path'), fs = require('node:fs'), { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist')), SHOTS = process.env.QA_SHOTS || '', PORT = takePort(), BASE = `http://127.0.0.1:${PORT}`;
let failed = 0; const check = (ok, m) => { if (!ok) failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); return ok; };
const VIEWS = [{ w: 393, h: 852, phone: true }, { w: 320, h: 640, phone: true }, { w: 1280, h: 800 }];
const line = (i) => `Line ${i} of a made-up answer that goes on and on.`;
const now = Date.now(), base = { stage: null, error: null, branch: 'task/made-up', capabilities: ['read_repository'], plan: null, meta: null, result: null, approval: null, createdAt: now - 60000, updatedAt: now, task: 'Tell a long made-up story.', steps: [{ id: '1', title: 'Read the project', status: 'done' }] };
const COMMAND = Array.from({ length: 90 }, (_, i) => `echo "made-up line ${i + 1}"`).join('\n');

async function open(browser, { w, h, phone = false }) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, locale: 'en-GB', colorScheme: 'dark', deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
  // The page asks every few seconds how far the task is; here several times a second, so that lines come in while he moves.
  await ctx.addInitScript(() => { for (const name of ['setTimeout', 'setInterval']) { const real = window[name].bind(window); window[name] = (f, ms, ...rest) => real(f, ms >= 1000 && ms <= 10000 ? 120 : ms, ...rest); } });
  await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  const p = await ctx.newPage(), s = { lines: 60, grows: true, asks: false };
  p.on('pageerror', (e) => check(false, `${w}: page error ${e.message}`));
  const task = () => (s.asks ? { ...base, id: 'r1', status: 'waiting_approval', assistantOutput: { text: 'It is short.', truncated: false }, approval: { id: 'ap-1', action: 'execute_command', title: 'Say it all', kind: 'execute', command: COMMAND, paths: [], reason: '', arguments: {}, diff: null } }
    : { ...base, id: 'r1', status: 'running', assistantOutput: { text: Array.from({ length: s.lines }, (_, i) => line(i + 1)).join('\n\n'), truncated: false } });
  await p.route(/\/api\/workspace$/, async (route) => { const r = await route.fetch(), v = await r.json(); v.projects = [{ ...v.projects[0], id: 'recipes', name: 'Recipe box', chats: [], files: [], memories: [], updatedAt: now }]; await route.fulfill({ response: r, json: v }); });
  const row = () => ({ tasks: [{ id: 'r1', projectId: 'recipes', projectName: 'Recipe box', title: base.task, status: s.asks ? 'waiting_approval' : 'running', stage: null, updatedAt: now, approvalAction: null }], total: 1 });
  await p.route(/\/api\/code\/(tasks|active)$/, (route) => route.fulfill({ json: row() }));
  await p.route(/\/api\/projects\/recipes\/code$/, (route) => { if (s.grows) s.lines += 1; return route.fulfill({ json: { repositories: [{ id: 'recipes-app' }], capabilities: ['read_repository'], defaultCapabilities: ['read_repository'], harnesses: [{ id: 'pi', label: 'pi', version: '1' }], promptPreparation: [], sandboxed: true, network: false, networkState: 'off', tasks: [task()] } }); });
  await p.route(/\/api\/projects\/\w+\/code\/\w+\/changes$/, (route) => route.fulfill({ json: { available: false, code: 'no_change' } }));
  await p.goto(`${BASE}/ui-v2.html#/code/recipes/r1`); await p.locator('.code-answer').waitFor({ timeout: 15000 });
  const at = () => p.evaluate(() => { const e = document.querySelector('.code-scroll'); return { top: e.scrollTop, high: e.scrollHeight, gap: e.scrollHeight - e.clientHeight - e.scrollTop }; });
  // Following: a new line is there one moment, and the page behind it the next. A page that doesn't follow is left further behind with every line.
  const follows = async () => { let a = await at(); for (let i = 0; i < 12 && a.gap >= 1.5; i += 1) { await p.waitForTimeout(40); a = await at(); } return a; };
  const comes = async (n) => { const from = s.lines; for (let i = 0; i < 100 && s.lines < from + n; i += 1) await p.waitForTimeout(50); await p.waitForTimeout(80); return s.lines - from; };
  return { ctx, p, s, at, follows, comes, 
    // Back at the end he waits for the next line there: here several come in a second, in life one in a few seconds.
    end: async (go = () => p.evaluate(() => { const e = document.querySelector('.code-scroll'); e.scrollTop = e.scrollHeight; })) => { s.grows = false; await p.waitForTimeout(300); await go(); await p.waitForTimeout(150); s.grows = true; await comes(3); } };
}

/** He goes up, and lines keep coming. */
async function leaves(o, name, move, [least, most]) {
  await o.end(); const before = await o.follows(), then = o.s.lines;
  if (!check(before.gap < 1.5, `${name}: it follows before (${before.gap.toFixed(1)} px from the end)`)) return;
  // From here on every new line stands below him: where he is, is what counts.
  await move(); await o.p.waitForTimeout(60); const a = await o.at(), came = o.s.lines - then; await o.comes(6); const b = await o.at();
  const went = before.top + (a.high - before.high) - a.top; // how far he is above the place the page would have put him
  check(b.high - a.high >= 40, `${name}: lines came in meanwhile (${Math.round(b.high - a.high)} px)`);
  check(b.top <= a.top + 1 && b.gap >= b.high - a.high, `${name}: he stays where he went (moved ${(b.top - a.top).toFixed(1)} px, now ${Math.round(b.gap)} px from the end; went up ${went.toFixed(1)})`);
  check(went >= least && went <= most + 8 + came * 60, `${name}: and the move itself was as small as meant (${went.toFixed(1)} px)`);
}

/** `move`, and then the next lines: does it still follow In between the window gets taller or the talk three lines shorter. */
const shrinks = { 'a taller window': async (o, v) => { await o.p.setViewportSize({ width: v.w, height: v.h + 90 }); }, 'a shorter talk': async (o) => { o.s.lines -= 3; } };
async function byItself(o, v, name, before, shrink, after, stays = true) {
  await o.p.setViewportSize({ width: v.w, height: v.h }); await o.end(); const f = await o.follows(); o.s.grows = false; await o.p.waitForTimeout(200);
  if (!check(f.gap < 1.5, `${name}: it follows before`)) return;
  await before(); const his = await o.at(); await shrinks[shrink](o, v); await o.p.waitForTimeout(300); const a = await o.at(); check(a.gap < 1.5, `${name}: the browser put it at the end (${a.gap.toFixed(1)} px)`);
  // As the talk grows again the browser brings him back to where he had gone, and no further.
  await after(); o.s.grows = true; await o.comes(9); const b = stays ? await o.follows() : await o.at();
  check(stays ? b.gap < 1.5 : b.gap >= 40 && b.top <= his.top + 1, `${name}: ${stays ? 'the next lines are followed' : `he had gone up, the next lines leave him where he went (${(b.top - his.top).toFixed(1)} px from there)`} (${b.gap.toFixed(1)} px from the end)`);
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => { setTimeout(r, 100); }); }
    await Promise.all(VIEWS.map(async (v) => {
      const o = await open(browser, v), { p } = o;
      try {
        const mid = { x: Math.round(v.w / 2), y: Math.round(v.h / 2) };
        await o.comes(8); const f = await o.follows(); check(f.gap < 1.5, `${v.w}: without a move it follows, line after line (${f.gap.toFixed(1)} px from the end)`);
        if (!v.phone) {
          await p.mouse.move(mid.x, mid.y);
          for (const n of [2, 4, 7, 60]) await leaves(o, `${v.w}, wheel ${n} px`, () => p.mouse.wheel(0, -n), [n - 1, n]);
          for (const key of ['ArrowUp', 'PageUp']) await leaves(o, `${v.w}, ${key}`, async () => { await p.evaluate(() => document.querySelector('.code-scroll').focus()); await p.keyboard.press(key); await p.waitForTimeout(400); }, [20, 900]);
          // A key moves the talk smoothly, and a line can come while it has gone only the first 2 px.
          await leaves(o, `${v.w}, the first 2 px of a key`, () => p.evaluate(() => { const e = document.querySelector('.code-scroll'); e.focus(); e.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true })); e.scrollTop -= 2; }), [1, 2]);
          await p.evaluate(() => document.activeElement?.blur());
          // His own way back down takes it up again.
          await o.end(() => p.mouse.wheel(0, 100000)); await o.comes(4); const g = await o.follows(); check(g.gap < 1.5, `${v.w}: down at the end again it follows (${g.gap.toFixed(1)} px)`);
        } else {
          const cdp = await o.ctx.newCDPSession(p), touch = (type, y) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x: mid.x, y }] });
          // The browser takes the first 15 px of a finger for a press.
          for (const n of [2, 4, 7, 60]) await leaves(o, `${v.w}, finger ${n} px`, async () => { await touch('touchStart', mid.y); await touch('touchMove', mid.y + 15.5); await touch('touchMove', mid.y + 15.5 + n); await p.waitForTimeout(80); await touch('touchEnd'); }, [0.5, n + 16]);
        }
        // The browser moves the talk up when it gets shorter or the window taller. He stood at the end, and that is no move of his, whatever his hand did a moment ago.
        const none = async () => {}, still = () => p.waitForTimeout(120);
        const focus = () => p.evaluate(() => document.querySelector('.code-scroll').focus()), key = (k) => async () => { await focus(); await p.keyboard.press(k); };
        // It stands still before it lifts: a busy machine would otherwise see a throw.
        const cdp2 = v.phone ? await o.ctx.newCDPSession(p) : null, drag = async (...ys) => { const [y, ...rest] = ys; const send = (type, at) => cdp2.send('Input.dispatchTouchEvent', { type, touchPoints: at === null ? [] : [{ x: mid.x, y: at }] }); await send('touchStart', y); for (const r of rest) await send('touchMove', r); await p.waitForTimeout(100); await send('touchMove', rest.at(-1)); await p.waitForTimeout(60); await send('touchEnd', null); };
        // Chromium keeps the first 15 px of a finger to itself, other browsers tell the page: here it is told.
        const trembles = (by) => p.evaluate(([y, by]) => { const at = document.querySelector('.code-column'); for (const [type, dy] of [['touchstart', 0], ['touchmove', by / 2], ['touchmove', by]]) at.dispatchEvent(new TouchEvent(type, { bubbles: true, touches: [new Touch({ identifier: 1, target: at, clientX: 50, clientY: y + dy })] })); }, [mid.y, by]);
        const push = v.phone ? { finger: () => drag(mid.y + 60, mid.y + 30, mid.y) } : { wheel: () => p.mouse.wheel(0, 40), End: key('End'), ArrowDown: key('ArrowDown'), PageDown: key('PageDown'), Space: key(' ') };
        const upBit = v.phone ? () => drag(mid.y, mid.y + 15.5, mid.y + 19.5) : () => p.mouse.wheel(0, -4);
        for (const shrink of Object.keys(shrinks)) {
          const at = `${v.w}, ${shrink}`;
          await byItself(o, v, `${at}, his hand away`, none, shrink, none);
          await byItself(o, v, `${at}, right after a bit up and down again`, async () => { await upBit(); await still(); await (v.phone ? push.finger() : p.mouse.wheel(0, 40)); await still(); }, shrink, none);
          if (v.phone) {
            await byItself(o, v, `${at}, a finger that only presses`, () => trembles(1.2), shrink, still);
            await byItself(o, v, `${at}, a finger that slips 6 px and moves nothing`, () => trembles(6), shrink, still);
          }
          if (!v.phone) await byItself(o, v, `${at}, the mouse button down`, () => p.mouse.down(), shrink, async () => { await p.mouse.up(); await p.waitForTimeout(1000); }); // for a second after a press nothing moves, on purpose
          // Gone up a little, and then the end came to him: it doesn't follow by itself, and one push down takes it up again though nothing is left to scroll.
          await byItself(o, v, `${at}, after he went up a bit`, async () => { await upBit(); await still(); }, shrink, none, false);
          for (const [by, go] of Object.entries(push)) await byItself(o, v, `${at}, he went up a bit, then ${by} down at the end`, async () => { await upBit(); await still(); }, shrink, async () => { await p.waitForTimeout(900); await go(); await p.waitForTimeout(1200); }); // in life the next line comes seconds later
        }
        if (!v.phone) await p.evaluate(() => document.activeElement?.blur());
        await p.setViewportSize({ width: v.w, height: v.h });
        // What the browser does by itself is no move of his: the talk gets shorter and longer again.
        await o.end(); o.s.grows = false; o.s.lines -= 12; await p.waitForTimeout(500); o.s.grows = true; await o.comes(8); const k = await o.follows(); check(k.gap < 1.5, `${v.w}: shorter and longer again by itself: it still follows (${k.gap.toFixed(1)} px)`);
        const covers = () => p.evaluate(() => {
          const foot = document.querySelector('.run-foot').getBoundingClientRect(), more = document.querySelector('[data-question-more]')?.getBoundingClientRect() ?? null, box = document.querySelector('.code-scroll').getBoundingClientRect();
          const last = [...document.querySelectorAll('.code-column *')].filter((e) => !e.children.length && e.textContent.trim() && (!e.closest('details:not([open])') || e.closest('summary')) && e.getBoundingClientRect().height > 0).at(-1).getBoundingClientRect();
          const words = [...document.querySelectorAll('[data-question] :is(p, .question-answers button)')].map((e) => e.getBoundingClientRect());
          const over = (a, b) => a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
          const mark = document.querySelector('[data-action-end]')?.getBoundingClientRect();
          return { last: Math.round(foot.top - last.bottom), end: mark ? Math.round((document.querySelector('.code-paper')?.getBoundingClientRect().bottom ?? foot.top) - mark.top) : null, more: !!more, onWords: more ? words.filter((r) => over(r, more)).length : 0, inFoot: !more || (more.top >= foot.top - 0.5 && more.bottom <= foot.bottom + 0.5), whole: !more || (more.right <= box.right + 0.5 && more.left >= box.left - 0.5) };
        });
        await o.end(); o.s.grows = false; await p.waitForTimeout(400); const c = await covers(); check(c.last >= 0, `${v.w}: at the end the last line stands above the box (${c.last} px)`);
        o.s.asks = true; await p.locator('[data-question-more]').waitFor({ timeout: 8000 }); await p.waitForTimeout(300); const q = await covers();
        check(q.more && q.onWords === 0 && q.inFoot && q.whole, `${v.w}: "It goes on below" stands in a row of its own and covers no line (${JSON.stringify(q)})`);
        if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `code-scroll-${v.w}-goes-on.png`) }); }
        await p.locator('[data-question-more]').click(); await p.waitForTimeout(900); const z = await covers(); check(z.end !== null && z.end >= 0, `${v.w}: a press leads to the end of the action, whole above the question (${z.end} px)`);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `code-scroll-${v.w}-end.png`) });
      } catch (e) { check(false, `${v.w}: ${e.message.split('\n').slice(0, 2).join(' ')}`); } finally { await o.ctx.close(); }
    }));
  } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed'); process.exit(failed ? 1 : 0);
})();
