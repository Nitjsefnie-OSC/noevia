#!/usr/bin/env node
// Every room on a phone on its side (568x320 and 844x390, touch) while something waits for an answer: the line takes no height, nothing that can be pressed or
// written in lies outside the page or under the line, and nothing goes sideways. Made-up chats, tasks and Novie over the stub server.
//   npm run build && QA_SHOTS=<dir> node qa/v2-low-view.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const ROOMS = [
  ['chat', '#/chat'], ['a chat', '#/chat/qa-c1'], ['projects', '#/projects'], ['a project', '#/projects/proj-qa1'], ['code', '#/code'], ['a new code task', '#/code/new'], ['agents', '#/agents'], ['earlier tasks', '#/agents/tasks'],
  ['a run', '#/agents/tasks/qa-pelican-pending'], ['diary', '#/diary'], ['diary files', '#/diary/files'], ['make', '#/make'], ['settings', '#/settings'], ['appearance', '#/settings/appearance'], ['models', '#/engine'], ["Novie's computer", '#/workspace/novie-computer'],
];
async function stub(extra) {
  const port = takePort();
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_NOVIE_SCREEN: 'live', ...extra }, stdio: 'ignore' });
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 300; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
  throw new Error('stub server did not start');
}
/** What lies outside the room the page has, or under the line. Something in a part that scrolls can be reached; that part itself must have a height worth the name. */
const outside = () => {
  const main = document.querySelector('main'); const m = main.getBoundingClientRect(); const l = document.querySelector('[data-waiting-line]')?.getBoundingClientRect() ?? null;
  const right = l && l.height > l.width ? l.left : m.right; const top = l && l.height <= l.width ? l.bottom : m.top;
  const shown = (e) => { const c = getComputedStyle(e); const r = e.getBoundingClientRect(); return c.visibility !== 'hidden' && c.opacity !== '0' && r.width > 2 && r.height > 2 && !e.closest('[inert], [aria-hidden="true"]'); };
  const scroller = (e) => { for (let p = e.parentElement; p && p !== main; p = p.parentElement) { if (/(auto|scroll)/.test(getComputedStyle(p).overflowY) && p.scrollHeight > p.clientHeight + 1) return p; } return null; };
  const name = (e) => (e.getAttribute('aria-label') || e.textContent || e.placeholder || e.tagName).trim().slice(0, 30);
  const bad = [];
  for (const e of main.querySelectorAll('button, a[href], input:not([type="file"]), textarea, select, [role="switch"]')) {
    if (!shown(e) || e.closest('[data-waiting-line]')) continue;
    // A page that runs on beneath the bars and the box keeps what they cover free inside itself, and says so to the browser (scroll-padding): what is left is its room.
    const s = scroller(e); const b = (s ?? e).getBoundingClientRect(); const kept = (side) => (s && parseFloat(getComputedStyle(s)[`scrollPadding${side}`])) || 0; const own = e.getBoundingClientRect();
    const r = { top: b.top + kept('Top'), bottom: b.bottom - kept('Bottom') }; r.height = r.bottom - r.top;
    if (r.top < top - 1 || r.bottom > m.bottom + 1) bad.push(`${name(e)}: ${s ? 'its list ' : ''}${Math.round(r.top)}-${Math.round(r.bottom)} of ${Math.round(top)}-${Math.round(m.bottom)}`);
    else if (s && r.height < 60) bad.push(`${name(e)}: only ${Math.round(r.height)} px to scroll in`);
    if (own.right > right + 1 || own.left < m.left - 1) { let side = false; for (let p = e.parentElement; p && p !== main; p = p.parentElement) side ||= /(auto|scroll)/.test(getComputedStyle(p).overflowX) && p.scrollWidth > p.clientWidth + 1; if (!side) bad.push(`${name(e)}: ${Math.round(own.left)}-${Math.round(own.right)} beside ${Math.round(m.left)}-${Math.round(right)}`); }
  }
  return { bad: [...new Set(bad)].slice(0, 8), line: l && { w: Math.round(l.width), h: Math.round(l.height), top: Math.round(l.top - m.top), right: Math.round(m.right - l.right) }, words: document.querySelector('[data-waiting-line]')?.textContent ?? '', side: document.documentElement.scrollWidth - innerWidth };
};
/** What a bar, or the box at the foot of a page, lies over once it was brought into view. Two things can't be free as a whole: what is higher than the room itself (then its beginning
 *  or its end must be), and a field of several lines, of which the browser shows the line that is written in. "Jump to latest" is not counted: it floats over a chat by design, on
 *  main as well, and goes away at the end. */
const under = (e) => {
  const lids = [...document.querySelectorAll('.top, .tabbar, .run-foot, [data-home-docked] .home-box')].filter((l) => l !== e && !l.contains(e) && l.getClientRects().length);
  let r = e.getBoundingClientRect(); if (r.width < 2 || r.height < 2) return null;
  const head = document.querySelector('.top')?.getBoundingClientRect(); const foot = lids.filter((l) => !l.matches('.top')).map((l) => l.getBoundingClientRect().top);
  const [from, to] = [head && head.height < innerHeight / 2 ? Math.max(0, head.bottom) : 0, Math.min(innerHeight, ...foot)];
  if (e.matches('textarea')) r = { left: r.left, right: r.right, top: r.top, bottom: Math.min(r.bottom, r.top + 28), width: r.width, height: 28 };
  if (r.height > to - from) return r.top >= from - 1 && r.top < to - 40 ? null : r.bottom <= to + 1 && r.bottom > from + 40 ? null : `${(e.textContent || e.tagName).trim().slice(0, 30)}: neither its beginning nor its end is in view`;
  const name = (e.getAttribute('aria-label') || e.textContent || e.placeholder || e.tagName).trim().slice(0, 30);
  for (const l of lids) { const b = l.getBoundingClientRect(); const over = Math.min(r.bottom, b.bottom) - Math.max(r.top, b.top); if (over > 1 && Math.min(r.right, b.right) - Math.max(r.left, b.left) > 1) return `${name}: ${Math.round(over)} of ${Math.round(r.height)} px under .${String(l.className).split(' ')[0]}`; }
  if (r.bottom > innerHeight + 1 || r.top < -1) return `${name}: ${Math.round(r.top)}-${Math.round(r.bottom)} outside the screen`;
  return null;
};
/** Every control of the page brought into view, one after the other, and then the way through it with Tab: none ends under a bar. */
async function reached(p) {
  const src = `(${under})`;
  const into = await p.evaluate((f) => {
    const look = eval(f); const main = document.querySelector('main'); const bad = []; let n = 0; // eslint-disable-line no-eval
    for (const e of main.querySelectorAll('button, a[href], input:not([type="file"]), textarea, select, [role="switch"]')) {
      const c = getComputedStyle(e); if (c.visibility === 'hidden' || c.opacity === '0' || !e.getClientRects().length || e.closest('[inert], [aria-hidden="true"], [data-waiting-line], .top')) continue;
      n += 1; e.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' }); const x = look(e); if (x) bad.push(x);
    }
    return { n, bad: bad.slice(0, 6) };
  }, src);
  // At the very end of the page as well: the last control stands above what covers the page.
  const last = await p.evaluate((f) => {
    const look = eval(f); const bad = []; // eslint-disable-line no-eval
    for (const s of document.querySelectorAll('main *')) { if (!/(auto|scroll)/.test(getComputedStyle(s).overflowY) || s.scrollHeight <= s.clientHeight + 1 || s.matches('textarea') || !s.getClientRects().length) continue; s.scrollTop = 1e6; const all = [...s.querySelectorAll('button, a[href], input:not([type="file"]), textarea, select')].filter((e) => e.getClientRects().length && getComputedStyle(e).visibility !== 'hidden' && !e.closest('[inert], [aria-hidden="true"]')); const e = all.sort((a, b) => a.getBoundingClientRect().bottom - b.getBoundingClientRect().bottom).pop(); const x = e && !/under \.top$/.test(look(e) ?? '') && look(e); if (x) bad.push(x); }
    return bad;
  }, src);
  const tabs = []; let steps = 0; const seen = new Set();
  await p.evaluate(() => { const m = document.querySelector('main'); for (const s of m.querySelectorAll('*')) if (s.scrollTop) s.scrollTop = 0; m.tabIndex = -1; m.focus({ preventScroll: true }); });
  for (; steps < 45; steps += 1) {
    await p.keyboard.press('Tab');
    const x = await p.evaluate((f) => { const e = document.activeElement; if (!e || e === document.body || !e.closest('main')) return { out: true }; window.qaTab ??= new WeakSet(); const again = window.qaTab.has(e); window.qaTab.add(e); return { again, bad: e.closest('.top, [data-waiting-line]') ? null : eval(f)(e) }; }, src); // eslint-disable-line no-eval
    if (x.out || x.again) break; if (x.bad && !seen.has(x.bad)) { seen.add(x.bad); tabs.push(x.bad); }
  }
  return { controls: into.n, steps, bad: [...into.bad, ...last.map((x) => `at the end: ${x}`), ...tabs.slice(0, 6).map((x) => `with Tab: ${x}`)] };
}
/** Novie's page at its fullest: she answers, one message of two lines waits, he writes the next one, and the line stands beside it. Every button must be there to be pressed. */
async function waitsWithHer(browser, servers, [width, height], locale, scheme) {
  const at = `${width}x${height}, Novie, one message waits, ${locale}, ${scheme}`;
  const { child, base: ip } = await stub({ QA_NOVIE_TAB: '1' }); servers.push(child);
  const base = ip.replace('127.0.0.1', 'localhost'); // the made-up passkey is for this name
  const ctx = await browser.newContext({ viewport: { width, height }, locale, colorScheme: scheme, isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
  try {
    await ctx.addInitScript((s) => { Document.prototype.hasFocus = () => false; try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    const p = await ctx.newPage();
    await p.goto(`${base}/ui-v2.html#/agents`); await p.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
    const { key } = await (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set: {} }) })).json();
    const cdp = await ctx.newCDPSession(p); await cdp.send('WebAuthn.enable');
    const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
    await cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 } });
    await p.locator('[data-novie-unlock]').tap();
    const box = p.locator('[data-novie-box]'); await box.waitFor({ timeout: 15000 });
    await box.fill('#slow'); await p.locator('[data-novie-send]').tap();
    await p.locator('[data-novie-stop]:not([disabled])').waitFor({ timeout: 8000 });
    await box.fill(locale === 'de-DE' ? 'Schau bitte auch im linken Ordner nach, dort liegen die Rechnungen vom letzten Sommer und die Briefe' : 'Please look in the folder on the left as well, the bills of last summer and the letters are in there');
    await p.locator('[data-novie-send="later"]').tap();
    // On a low view one line in the box stands for the list.
    await p.locator('[data-novie-waits="there"]').waitFor({ state: 'attached', timeout: 8000 }); await p.locator('[data-novie-waits-line]').waitFor({ timeout: 8000 });
    await box.fill(locale === 'de-DE' ? 'Und dann noch das hier' : 'And then this one');
    await p.locator('[data-novie-send="later"]').waitFor({ state: 'visible', timeout: 8000 }); await p.locator('[data-waiting-line]').waitFor({ timeout: 8000 }); await p.waitForTimeout(400);
    const m = await p.evaluate(() => {
      const main = document.querySelector('main').getBoundingClientRect(); const h = (s) => Math.round(document.querySelector(s)?.getBoundingClientRect().height ?? 0);
      const all = [...document.querySelectorAll('.nt-box textarea, .nt-box button')].filter((e) => e.getClientRects().length);
      const lost = all.filter((e) => { const r = e.getBoundingClientRect(); const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); return r.top < main.top - 1 || r.bottom > main.bottom + 1 || r.right > main.right + 1 || !(hit && (e.contains(hit) || hit.contains(e))); }).map((e) => `${(e.getAttribute('aria-label') || e.textContent).trim().slice(0, 34)} ${Math.round(e.getBoundingClientRect().top)}-${Math.round(e.getBoundingClientRect().bottom)}`);
      return { page: Math.round(main.height), talk: Math.round((document.querySelector('.nt .run-foot') ?? document.querySelector('.nt-queue')).getBoundingClientRect().top - document.querySelector('.nt-scroll').getBoundingClientRect().top), waits: h('.nt-queue'), box: h('.nt-box'), buttons: all.length, lost, side: document.documentElement.scrollWidth - innerWidth };
    });
    if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${width}-novie-waits-${locale.slice(0, 2)}-${scheme}.png`) }); }
    check(m.lost.length === 0 && m.buttons >= 3 && m.side <= 0, `${at}: every button of the box can be pressed (${JSON.stringify(m)})`);
    check(m.talk >= 84 && m.waits === 0, `${at}: three lines of the talk are in view, ${m.talk} px`);
    await p.locator('[data-novie-waits-line]').tap(); await p.waitForTimeout(300);
    const open = await p.evaluate(() => { const main = document.querySelector('main').getBoundingClientRect(), bar = document.querySelector('.tabbar'), low = bar?.getClientRects().length ? bar.getBoundingClientRect().top : main.bottom, box = document.querySelector('.nt-box').getBoundingClientRect(), list = document.querySelector('.nt-queue').getBoundingClientRect(), his = document.querySelector('[data-novie-waits]').getBoundingClientRect(); return { box: Math.round(box.bottom), low: Math.round(low), his: Math.round(Math.min(his.bottom, list.bottom) - Math.max(his.top, list.top)) }; });
    check(open.box <= open.low + 1 && open.his >= 28, `${at}: the list open: his message is there, and the whole box stands above the tab bar`, open);
    await p.locator('[data-novie-waits-line]').tap();
    await p.locator('[data-novie-send="later"]').tap();
    const two = await p.waitForFunction(() => document.querySelectorAll('[data-novie-waits="there"]').length === 2, null, { timeout: 8000 }).then(() => true, () => false);
    check(two, `${at}: pressed, and the second one waits too`);
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); } finally { await ctx.close(); }
}
/** A phone with a notch, turned either way: the strip stands right beside the notch, not under it and with no gap, and the page ends where the strip begins. */
async function notch(browser, servers, side) {
  const [width, height, inset] = [844, 390, 47]; const at = `${width}x${height}, the notch at the ${side}`; const right = side === 'right' ? inset : 0; const left = side === 'left' ? inset : 0;
  const { child, base } = await stub({}); servers.push(child);
  const ctx = await browser.newContext({ viewport: { width, height }, locale: 'en-GB', colorScheme: 'dark', isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
  try {
    await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; });
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    const p = await ctx.newPage(); await (await ctx.newCDPSession(p)).send('Emulation.setSafeAreaInsetsOverride', { insets: { top: 0, right, bottom: 21, left } });
    for (const [room, hash] of [['a chat', '#/chat/qa-c1'], ["Novie's computer", '#/workspace/novie-computer']]) {
      await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html${hash}`); await p.locator('main [data-waiting-line]').waitFor({ timeout: 20000 }); await p.waitForTimeout(900);
      if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${width}-notch-${side}-${room.replace(/\W+/g, '-')}.png`) }); }
      const m = await p.evaluate(() => { const r = (q) => document.querySelector(q).getBoundingClientRect(); const l = r('[data-waiting-line]'); const main = document.querySelector('main'); const c = getComputedStyle(main); const root = getComputedStyle(document.getElementById('root')); return { inset: [parseFloat(root.paddingLeft), parseFloat(root.paddingRight)], strip: [l.left, l.right], page: main.getBoundingClientRect().right - parseFloat(c.paddingRight) - parseFloat(c.borderRightWidth) }; });
      check(m.inset[0] === left && m.inset[1] === right, `${at}, ${room}: the page knows of the notch (${m.inset})`);
      check(Math.abs(m.strip[1] - (width - right)) <= 1 && Math.abs(m.strip[1] - m.strip[0] - 44) <= 1 && Math.abs(m.page - m.strip[0]) <= 1, `${at}, ${room}: the strip is 44 px, beside the notch, without a gap (${JSON.stringify(m)})`);
      const o = await p.evaluate(outside); check(o.bad.length === 0 && o.side <= 0, `${at}, ${room}: nothing outside (${o.bad.join('; ') || 'all in'}, ${o.side})`);
    }
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); } finally { await ctx.close(); }
}
(async () => {
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const servers = [];
  try {
    await Promise.all([['old', {}, ROOMS], ['hers', { QA_NOVIE_TAB: '1' }, [['Novie', '#/agents'], ['earlier tasks', '#/agents/tasks'], ["Novie's computer", '#/workspace/novie-computer']]]].flatMap(([who, env, rooms]) => [[568, 320], [844, 390]].map(async ([width, height]) => {
      const { child, base } = await stub(env); servers.push(child);
      const ctx = await browser.newContext({ viewport: { width, height }, locale: 'en-GB', colorScheme: 'dark', isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
      await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; });
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      for (const [room, hash] of rooms) {
        const at = `${width}x${height}${who === 'hers' ? ' (Novie)' : ''}, ${room}`;
        await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html${hash}`);
        await p.locator('main').waitFor({ timeout: 20000 });
        const there = await p.locator('main [data-waiting-line]').waitFor({ timeout: 10000 }).then(() => true, () => false);
        await p.waitForFunction(() => !document.querySelector('main [data-lazy-loading], [data-chat-loading]'), null, { timeout: 10000 }).catch(() => undefined); await p.waitForTimeout(700);
        if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${width}-${who}-${room.replace(/\W+/g, '-')}.png`) }); }
        const o = await p.evaluate(outside);
        check(there && o.line && o.line.w === 44 && o.line.h >= 44 && o.line.top === 0 && o.line.right === 0 && /wait/.test(o.words), `${at}: the line stands at the edge (${JSON.stringify(o.line)})`);
        check(o.bad.length === 0 && o.side <= 0, `${at}: nothing outside (${o.bad.join('; ') || 'all in'}, ${o.side})`);
        const r = await reached(p); check(r.bad.length === 0, `${at}: ${r.controls} controls and ${r.steps} steps with Tab, none ends under a bar (${r.bad.join('; ') || 'all free'})`);
      }
      await ctx.close();
    })));
    await Promise.all([[[568, 320], 'en-GB', 'dark'], [[568, 320], 'de-DE', 'dark'], [[568, 320], 'de-DE', 'light'], [[568, 320], 'fr-FR', 'dark'], [[844, 390], 'de-DE', 'dark']].map((x) => waitsWithHer(browser, servers, ...x)).concat(['right', 'left'].map((side) => notch(browser, servers, side))));
  } catch (e) { check(false, `stopped: ${e.message}`); } finally { await browser.close(); for (const s of servers) s.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})();
