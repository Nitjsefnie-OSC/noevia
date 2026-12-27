#!/usr/bin/env node
// "What allows works only after its beginning and its end were in view, and only on a button that stands still": the eight ways around it (and [hand]: he is never kept from an answer), tried in the built app with nothing shortened and
// nothing pretended (Security, Dec 25, 2026): its own times, the browser's own view, its own layout. The unit tests set the times to nothing; this script is the proof.
// One check, [fold], [keyboard], … each; the runs that must fail (each rule taken out of a build of its own) name theirs with QA_ONLY.
//   npm run build && node qa/v2-real-gate.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const ONLY = process.env.QA_ONLY || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m, seen) => { if (!ok) failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };
const lines = (n) => Array.from({ length: n }, (_, i) => `Line ${i + 1} of the note`).join('\n');
const SIZES = [{ name: 'phone', width: 390, height: 844, touch: true }, { name: 'computer', width: 1280, height: 800 }];

(async () => {
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    /** A chat whose question waits; `n` lines are to be written. `early`: a press in the very moment in which something can be pressed, sooner than any hand. */
    const open = async (size, n, early = false, talk = 0, late = false) => {
      const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, colorScheme: 'dark', ...(size.touch ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${size.name}: page error ${e.message}`));
      const answers = []; const g = { asked: !late };
      const pending = [{ id: 'g1', kind: 'write', card: { id: 'g1', name: 'write_file', targetKind: 'drive', target: 'Notes/long.md', args: JSON.stringify({ path: 'Notes/long.md', content: lines(n) }) } }];
      await p.route(/\/api\/tool-approvals(\?|\/|$)/, async (route) => { if (route.request().method() === 'POST') { answers.push(route.request().postDataJSON().decision); await route.fulfill({ json: { ok: true } }); } else await route.fulfill({ json: { pending: answers.length || !g.asked ? [] : pending } }); });
      await p.route(/\/api\/chats\/qa-c1\/history/, (route) => route.fulfill({ json: route.request().method() === 'GET' ? { history: [...Array.from({ length: talk }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: `Something said before, number ${i + 1}. ${'It goes on for a while. '.repeat(i % 2 ? 12 : 2)}` })), { role: 'user', content: 'Save this for me, please.' }], revision: 'r1' } : { ok: true, revision: 'r1' } }));
      if (early) await p.addInitScript(() => {
        window.early = 0; const done = new WeakSet();
        new MutationObserver(() => { for (const b of document.querySelectorAll('[data-approval="open"] button')) if (/^(Approve|Allow)/.test(b.textContent) && !b.disabled && !done.has(b)) { done.add(b); window.early += 1; b.click(); } }).observe(document, { subtree: true, childList: true, attributes: true });
      });
      await p.goto(`${base}/ui-v2.html#/chat/qa-c1`);
      const card = p.locator('[data-approval="open"]').first(); await (late ? p.getByText('Save this for me, please.').first() : card).waitFor({ timeout: 20000 });
      Object.assign(g, {
        p, ctx, card, answers, pending, allow: card.locator('button', { hasText: /^Approve$/ }), start: card.locator('[data-request-start]'), end: card.locator('[data-request-end]'),
        /** Puts the end `up` px above the lower edge of the talk. The wheel says first that he left the end, or the chat would follow it. */
        put: async (up) => { await g.end.evaluate((e, u) => { let box = e.parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; box.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true, cancelable: true })); box.scrollTop += e.getBoundingClientRect().bottom - (box.getBoundingClientRect().bottom - u); }, up); await p.waitForTimeout(60); },
        /** Its beginning, a little under the upper edge of the talk, for long enough. */
        top: async () => { await g.start.evaluate((e) => { let box = e.parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; box.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true, cancelable: true })); box.scrollTop += e.getBoundingClientRect().top - box.getBoundingClientRect().top - 24; }); await p.waitForTimeout(600); },
        /** Where the beginning stands under the upper edge of the talk, and how far the talk is scrolled. */
        where: () => g.start.evaluate((e) => { let box = e.parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; return { start: Math.round(e.getBoundingClientRect().top - box.getBoundingClientRect().top), high: box.clientHeight, top: Math.round(box.scrollTop) }; }),
        /** Whatever he has had before him: away from the end, and the page a little shorter, asks for both anew. */
        unsee: async () => { await g.put(-300); await p.setViewportSize({ width: size.width, height: size.height - 80 }); check(!(await g.on(400)), `${size.name}: away from the end and the page made shorter: off`); },
        /** What really lies on the last line, and whether the line is on the screen. */
        live: () => g.end.evaluate((e) => { const r = e.getBoundingClientRect(); let box = e.parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; const b = box.getBoundingClientRect(); const over = [0.05, 0.5, 0.95].map((x) => document.elementFromPoint(r.left + r.width * x, r.top - 4)).filter((h) => h && !h.contains(e) && e.compareDocumentPosition(h) & 4).map((h) => h.textContent.trim() || h.tagName); return { inside: r.bottom <= Math.min(b.bottom, innerHeight) + 1 && r.top >= b.top, over }; }),
        on: async (ms = 700) => { await p.waitForTimeout(ms); return g.allow.isEnabled(); },
        shot: async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `gate-${size.name}-${name}.png`) }); } },
      });
      return g;
    };
    const TESTS = {
      tap: async (size, at) => {
        const g = await open(size, 2, true);
        check(await g.on(1000), `${at} a request that fits can be allowed without any scrolling`);
        check(await g.p.evaluate(() => window.early) >= 1 && g.answers.length === 0, `${at} pressed in the moment it came on: no answer`, g.answers);
        await (size.touch ? g.allow.tap() : g.allow.click()); await g.p.waitForTimeout(300);
        check(g.answers.join() === 'approve', `${at} the same button half a second later: one answer`, g.answers);
        return g;
      },
      fold: async (size, at) => {
        const g = await open(size, 120);
        await g.put(12); await g.p.waitForTimeout(600); // not at the end of the talk, or the chat would follow it
        check(!(await g.on(0)) && (await g.live()).inside, `${at} folded, with its end in view: off`);
        await g.card.locator('[data-approval-show-all]').evaluate((b) => b.click());
        await g.p.waitForTimeout(100); const now = await g.live();
        check(!now.inside && !(await g.on()), `${at} opened: its end is out of view, and it stays off`, now);
        await g.shot('fold');
        await g.top(); await g.put(120); check(await g.on(), `${at} its beginning and its new end in view: on`);
        return g;
      },
      keyboard: async (size, at) => {
        const g = await open(size, 70);
        await g.unsee();
        // A keyboard that has just come up lies over the page, which hasn't got its new height yet: only the visible part says so, and tells nobody.
        await g.p.evaluate((h) => { const real = window.visualViewport; window.under = h; Object.defineProperty(window, 'visualViewport', { configurable: true, get: () => new Proxy(real, { get: (o, k) => (k === 'height' && window.under ? window.under : typeof o[k] === 'function' ? o[k].bind(o) : o[k]) }) }); }, Math.round(size.height * 0.45));
        await g.top(); await g.put(60); const now = await g.live(); const y = await g.end.evaluate((e) => e.getBoundingClientRect().bottom);
        check(now.inside && y > size.height * 0.45, `${at} the end stands on the page, under the keyboard`, { now, y });
        check(!(await g.on(900)), `${at} under the keyboard is not in view: off`);
        await g.p.evaluate(() => { window.under = 0; }); await g.top(); await g.put(60); check(await g.on(), `${at} the keyboard is gone, both in view: on`);
        return g;
      },
      jump: async (size, at) => {
        const g = await open(size, 70);
        await g.unsee(); await g.top(); const button = g.p.getByRole('button', { name: 'Jump to latest' }); await button.waitFor({ timeout: 5000 });
        const up = await button.evaluate((b) => { let box = document.querySelector('[data-request-end]').parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; const r = b.getBoundingClientRect(); return box.getBoundingClientRect().bottom - (r.top + r.height / 2) - 4; });
        await g.put(up); await g.p.waitForTimeout(150); const now = await g.live();
        check(now.inside && now.over.length > 0, `${at} the last line is inside the page, under "Jump to latest"`, now);
        await g.shot('jump');
        check(!(await g.on(900)), `${at} covered by it: off`);
        await g.put(up + 80); check(await g.on() && (await g.live()).over.length === 0, `${at} a little further, free of it: on`);
        return g;
      },
      still: async (size, at) => {
        const g = await open(size, 70, false, 30);
        await g.unsee(); await g.top();
        // The page shifts under him every 60 ms, as while an answer streams: the end is in view all the time, but never at rest.
        await g.put(160);
        const moving = await g.end.evaluate(async (e) => { let box = e.parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; const allow = [...document.querySelectorAll('[data-approval="open"] button')].find((b) => b.textContent === 'Approve'); let on = 0; for (let i = 0; i < 25; i += 1) { box.scrollTop += i % 2 ? 40 : -40; await new Promise((r) => setTimeout(r, 60)); if (!allow.disabled) on += 1; } return on; });
        check(moving === 0 && await g.on(), `${at} in view but moving: off for a second and a half; standing still: on`, { moving });
        // The question is there when the page is loaded, a longer talk above it. Turned both ways: the page can't show its beginning and its end together, so whatever it does with itself, Allow is never on.
        const wrong = [];
        for (const start of ['its end', 'further up']) {
          await g.p.reload(); await g.card.waitFor({ timeout: 20000 }); await g.p.waitForTimeout(500);
          if (start === 'further up') await g.put(-500);
          else { await g.p.getByRole('button', { name: 'Jump to latest' }).click(); await g.p.waitForTimeout(900); const now = await g.live(); if (!now.inside) wrong.push('its end was not reached'); }
          for (const [w, h] of [[size.height, size.touch ? size.width : 600], [size.width, size.height]]) { await g.p.setViewportSize({ width: w, height: h }); for (let i = 0; i < 10; i += 1) { await g.p.waitForTimeout(100); const on = await g.allow.isEnabled(); if (on) wrong.push(`${start}, ${w}x${h}, ${i * 100} ms`); } }
        }
        check(wrong.length === 0, `${at} there at load, a long talk above it, turned both ways: never on by itself`, wrong);
        await g.shot('still');
        return g;
      },
      words: async (size, at) => {
        const g = await open(size, 70);
        await g.top(); await g.put(120); check(await g.on(), `${at} its beginning and its end in view: on`);
        await g.put(-300); check(await g.on(300), `${at} scrolled up: still on`);
        // The server sends other words under the same question, exactly as long; the page asks every few seconds.
        g.pending[0].card.args = g.pending[0].card.args.replaceAll('of the note', 'of the memo');
        await g.card.getByText('of the memo').first().waitFor({ timeout: 9000 });
        check(!(await g.on()) && !(await g.card.innerText()).includes('of the note'), `${at} other words under the same question: they are shown, and off until read`);
        await g.shot('words');
        await g.put(120); check(!(await g.on()), `${at} only their end in view: off`);
        await g.top(); check(await g.on(), `${at} their beginning too: on`);
        return g;
      },
      turn: async (size, at) => {
        const g = await open(size, 70);
        await g.top(); await g.put(120); check(await g.on(), `${at} its beginning and its end in view: on`);
        await g.put(-900); check(await g.on(), `${at} scrolled up again: still on`);
        await g.p.setViewportSize({ width: size.height, height: size.width > 1000 ? 600 : size.width });
        check(!(await g.on()) && !(await g.live()).inside, `${at} turned, with its end out of view: off`);
        await g.top(); check(!(await g.on(0)), `${at} only its beginning in view: off`);
        // Slowly down, and in the moment it comes on the last line really stands free.
        let first = null;
        for (let i = 0; i < 60 && !first; i += 1) { await g.p.evaluate(() => { let box = document.querySelector('[data-request-end]').parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; const gap = document.querySelector('[data-request-end]').getBoundingClientRect().bottom - box.getBoundingClientRect().bottom; box.scrollTop += gap > 60 ? gap - 40 : 6; }); await g.p.waitForTimeout(300); if (await g.allow.isEnabled()) first = await g.live(); }
        check(!!first && first.inside && first.over.length === 0, `${at} scrolled down slowly: on only when the last line stands free, by its place now`, first);
        await g.shot('turn');
        return g;
      },
      hand: async (size, at) => {
        // A phone's keyboard: the page has its new height already (public/viewport.js), and the visible part says so too. Small phones; and one on its side, without a keyboard: with one nothing is left of the talk there. At 286 px 46 of the talk are left, as at 330 with the line for what waits: "Jump to latest" would cover them.
        for (const [w, h, left] of size.touch ? [[390, 844, 369], [320, 568, 300], [844, 390, 390], [844, 286, 286]] : [[1280, 800, 420]]) {
          const g = await open({ ...size, width: w, height: h }, 70, false, 30); const say = `${at} ${w}x${h}, ${left} left:`;
          if (left < h) await g.p.evaluate((k) => {
            const real = window.visualViewport, root = document.documentElement, set = CSSStyleDeclaration.prototype.setProperty;
            Object.defineProperty(window, 'visualViewport', { configurable: true, get: () => new Proxy(real, { get: (o, x) => (x === 'height' ? k : typeof o[x] === 'function' ? o[x].bind(o) : o[x]) }) });
            CSSStyleDeclaration.prototype.setProperty = function (n, v, i) { return set.call(this, n, n === '--visible-viewport-height' ? `${k}px` : v, i); };
            root.style.setProperty('--visible-viewport-height', ''); root.toggleAttribute('data-short-viewport', k <= 550); real.dispatchEvent(new Event('resize')); window.dispatchEvent(new Event('resize'));
          }, left);
          await g.p.waitForTimeout(800);
          const no = g.card.locator('button', { hasText: /^Deny$/ }), way = g.card.locator('[data-question-more]'), said = [];
          // By a finger's way: each line that leads somewhere, then the answers themselves.
          for (let i = 0; i < 4 && await way.count(); i += 1) {
            said.push(await way.textContent()); await way.evaluate((b) => b.click()); await g.p.waitForTimeout(700);
            if (h < 350) continue; // looking for Deny scrolls to the end and back, and that alone takes "Jump to latest" away
            const at2 = await no.evaluate((b) => { let box = b.parentElement; while (box && !/(auto|scroll)/.test(getComputedStyle(box).overflowY)) box = box.parentElement; const was = box.scrollTop; b.scrollIntoView({ block: 'nearest' }); const r = b.getBoundingClientRect(), there = !!document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.closest('button')?.isSameNode(b); box.scrollTop = was; return { there, disabled: b.disabled, pad: box.style.paddingBottom + box.style.paddingTop }; });
            check(at2.there && !at2.disabled && !at2.pad, `${say} after "${said.at(-1)}" Deny can be reached and pressed`, at2);
          }
          check(said.length > 0 && await g.on(), `${say} the lines lead to its end and its beginning, and then it can be allowed`, said);
          await g.shot(`hand-${w}`);
          await no.scrollIntoViewIfNeeded(); await g.p.waitForTimeout(700); await no.click(); await g.p.waitForTimeout(300);
          check(g.answers.join() === 'deny', `${say} and declined`, g.answers);
          await g.ctx.close();
        }
        return open(size, 2);
      },
      begin: async (size, at) => {
        const g = await open(size, 70, false, 30, true);
        // He stands at the end of the talk when the question comes: longer than the view, it is met at its beginning.
        g.asked = true; await g.card.waitFor({ timeout: 9000 }); await g.p.waitForTimeout(700);
        const met = await g.where();
        check(met.start >= 0 && met.start < 80 && !(await g.live()).inside && !(await g.on(0)), `${at} longer than the view: met at its beginning, and off`, met);
        await g.shot('begin');
        // Its end alone: a page made shorter asks for both anew while he stands there.
        await g.put(120); check(await g.on(), `${at} then its end: on`);
        await g.p.setViewportSize({ width: size.width, height: size.height - 80 }); await g.put(120); const now = await g.live();
        check(now.inside && now.over.length === 0 && (await g.where()).start < 0 && !(await g.on(1200)), `${at} at its end, free and at rest, the beginning not seen: off`, now);
        const way = g.card.locator('[data-question-more]');
        check(await way.textContent() === 'It begins further up' && await g.allow.getAttribute('aria-describedby') === await way.getAttribute('id'), `${at} and it says so, with the button`);
        await g.shot('begin-above');
        await way.focus(); await g.p.keyboard.press('Enter'); check(await g.on(900) && (await g.where()).start >= 0 && await way.count() === 0, `${at} Enter on that line leads to the beginning: on`, await g.where());
        await g.ctx.close();
        // The same question while he reads something further up: nothing moves, and it stays unseen.
        const r = await open(size, 70, false, 30, true);
        const box = r.p.getByText('Something said before, number 5.').first();
        await box.evaluate((e) => { let b = e.parentElement; while (b && !/(auto|scroll)/.test(getComputedStyle(b).overflowY)) b = b.parentElement; b.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true, cancelable: true })); b.scrollTop += e.getBoundingClientRect().top - b.getBoundingClientRect().top - 40; });
        await r.p.waitForTimeout(400); const was = await box.evaluate((e) => Math.round(e.getBoundingClientRect().top));
        r.asked = true; await r.card.waitFor({ state: 'attached', timeout: 9000 }); await r.p.waitForTimeout(900);
        const is = await box.evaluate((e) => Math.round(e.getBoundingClientRect().top));
        check(Math.abs(is - was) <= 1 && !(await r.on(0)), `${at} he reads further up: nothing moves, and it stays off`, { was, is });
        // He goes to its end by himself, and then something small changes in the talk: he stays there, with the answers under his finger.
        const ways = {
          'by the line': (g2) => g2.card.locator('[data-question-more]').evaluate((b) => b.click()),
          'by hand': (g2) => g2.end.evaluate(async (e) => { let b = e.parentElement; while (b && !/(auto|scroll)/.test(getComputedStyle(b).overflowY)) b = b.parentElement; for (let i = 0; i < 99 && b.scrollHeight - b.scrollTop - b.clientHeight > 1; i += 1) { b.dispatchEvent(new WheelEvent('wheel', { deltaY: 300, bubbles: true, cancelable: true })); b.scrollTop += 300; await new Promise((done) => setTimeout(done, 20)); } }),
          'with "Jump to latest"': (g2) => g2.p.locator('[aria-label="Jump to latest"]').evaluate((b) => b.click()),
        };
        for (const [i, [how, go]] of Object.entries(ways).entries()) {
          const g2 = i ? await open(size, 70, false, 30, true) : r;
          if (i) { await g2.p.getByText('Something said before, number 5.').first().evaluate((e) => { let b = e.parentElement; while (b && !/(auto|scroll)/.test(getComputedStyle(b).overflowY)) b = b.parentElement; b.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true, cancelable: true })); b.scrollTop += e.getBoundingClientRect().top - b.getBoundingClientRect().top - 40; }); await g2.p.waitForTimeout(400); g2.asked = true; await g2.card.waitFor({ state: 'attached', timeout: 9000 }); await g2.p.waitForTimeout(500); }
          await go(g2); await g2.p.waitForTimeout(1500);
          const there = await g2.live(), before = await g2.where();
          for (let n = 0; n < 3; n += 1) { await g2.end.evaluate((e) => { let b = e.parentElement; while (b && !/(auto|scroll)/.test(getComputedStyle(b).overflowY)) b = b.parentElement; const more = document.createElement('div'); more.style.height = '6px'; b.firstElementChild.append(more); }); await g2.p.waitForTimeout(200); }
          const after = await g2.where();
          check(there.inside && (await g2.live()).inside && Math.abs(after.top - before.top) <= 40, `${at} he goes to its end ${how}, and something changes in the talk: he stays there`, { before, after });
          if (i) await g2.ctx.close();
        }
        return r;
      },
    };
    const jobs = Object.entries(TESTS).filter(([k]) => !ONLY || k === ONLY).flatMap(([k, run]) => SIZES.map((size) => [k, run, size]));
    await Promise.all(Array.from({ length: 4 }, async () => { while (jobs.length) { const [k, run, size] = jobs.shift(); try { const g = await run(size, `[${k}] ${size.name}:`); await g.ctx.close(); } catch (e) { check(false, `[${k}] ${size.name}: stopped: ${String(e.message).slice(0, 200)}`); } } }));
  } catch (e) { check(false, `stopped: ${e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-real-gate: all checks passed');
  process.exit(failed ? 1 : 0);
})();
