#!/usr/bin/env node
// Noevia opens on Novie: browser check and pictures, on the stub server's made-up door with Chrome's virtual authenticator.
// - signed in, nothing pressed: her page, one touch by itself, the talk; a reload within the 12 hours asks nothing; without the focus the button stands there
// - the bar's order and sizes, the names in one line, her menu, the locked page without a menu, the old tasks behind one row
'use strict';
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(__dirname, '..', '..', 'reports', 'novie-home'));
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core');
const SIZES = [
  { name: '390', width: 390, height: 844, phone: true, schemes: ['dark', 'light'] }, { name: '390-de', width: 390, height: 844, phone: true, schemes: ['dark'], locale: 'de-DE' }, { name: '320', width: 320, height: 640, phone: true, schemes: ['dark'] },
  { name: '320-de', width: 320, height: 640, phone: true, schemes: ['dark'], locale: 'de-DE' },
  { name: '1440', width: 1440, height: 900, schemes: ['dark', 'light'] },
];
let failed = 0, passed = 0;
const check = (ok, what, seen) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${what}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };

async function stub() {
  const port = await new Promise((r) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => r(p)); }); });
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'novies-place', QA_NOVIE_TAB: '1', QA_CODE: '1' }, stdio: 'ignore' });
  const base = `http://localhost:${port}`;
  for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 100)); }
  throw new Error('stub server did not start');
}
const door = async (base, set) => (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set }) })).json();
async function signIn(base) {
  await fetch(`${base}/api/auth/login/password`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'qa-v2', password: 'qa-v2-password' }) });
}
async function passkey(ctx, page, base) {
  const { key } = await door(base);
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 } });
}

async function walk(browser, size, scheme) {
  const at = `${size.name}/${scheme}`, de = size.locale === 'de-DE';
  const { child, base } = await stub();
  const make = async (focus) => {
    const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, colorScheme: scheme, isMobile: !!size.phone, deviceScaleFactor: size.phone ? 2 : 1, hasTouch: !!size.phone, reducedMotion: 'reduce', locale: size.locale || 'en-US' });
    await ctx.addInitScript(({ s, f }) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } Document.prototype.hasFocus = () => f; }, { s: scheme, f: focus });
    if (de) await ctx.route('**/api/auth/session', async (r) => { const res = await r.fetch(); const b = await res.json(); if (b.user) b.user.locale = 'de-DE'; await r.fulfill({ response: res, json: b }); });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => check(false, `${at}: page error ${String(e).slice(0, 160)}`));
    return { ctx, page };
  };
  const shot = (page, name) => page.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-${name}.png`) });
  const order = (page) => page.evaluate((phone) => [...document.querySelectorAll(phone ? '[data-phone-tabs] button' : '[data-slim-menu] > a')].map((b) => b.dataset.phoneTab || b.dataset.mode), !!size.phone);
  const fits = async (page, what) => {
    const l = await page.evaluate(() => {
      const seen = (e) => e.getClientRects().length > 0;
      const cut = [...document.querySelectorAll('[data-phone-tabs] button > span:not(.sr-only, .tab-lit-icon), .slim-item > span:not(.sr-only, .slim-dot), .nt-bar small, .nt-stop .nav-i > span, [data-phone-menu] .nav-i > span')].filter((e) => seen(e) && e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent);
      const small = [...document.querySelectorAll('[data-phone-tabs] button, .nt button, .nt textarea, main [data-menu-button]')].filter(seen).map((e) => { const r = e.getBoundingClientRect(); return { t: (e.getAttribute('aria-label') || e.textContent).slice(0, 24), w: Math.round(r.width), h: Math.round(r.height) }; }).filter((r) => r.w < 44 || r.h < 44);
      return { over: document.documentElement.scrollWidth - innerWidth, cut, small };
    });
    const off = await page.evaluate((phone) => { const n = document.querySelector('.nt-bar :is(b, h1)'), page = document.querySelector(phone ? '[data-shell]' : 'main').getBoundingClientRect(); if (!n) return null; const range = document.createRange(); range.selectNodeContents(n); const r = range.getBoundingClientRect(); return r.x + r.width / 2 - (page.x + page.width / 2); }, !!size.phone);
    if (what !== 'menu') check(off !== null && Math.abs(off) <= 1, `${at}: ${what}: her name is in the middle`, off);
    check(l.over <= 0 && l.cut.length === 0, `${at}: ${what}: nothing sticks out or is cut`, l);
    if (size.phone) check(l.small.length === 0, `${at}: ${what}: big enough for a thumb`, l.small);
  };
  let one = null;
  try {
    await signIn(base);
    // Without the focus nothing asks: the locked page as it stands.
    one = await make(false);
    await passkey(one.ctx, one.page, base);
    await one.page.goto(`${base}/`);
    await one.page.locator('[data-novie-tab="locked"]').waitFor({ timeout: 20000 });
    await one.page.waitForTimeout(700);
    check((await door(base)).touches === 0, `${at}: without the focus nothing asks`);
    check(await one.page.locator('.second-menu, main [data-menu-button]').count() === 0, `${at}: locked: no menu`);
    check(await one.page.locator('[data-novie-sign="unknown"]').count() === 1, `${at}: locked: the sun is empty`);
    await fits(one.page, 'locked'); await shot(one.page, '1-locked');
    await one.ctx.close();

    one = await make(true);
    const { page, ctx } = one;
    await passkey(ctx, page, base);
    // The words before the window: seen by the page itself, since the made-up passkey answers at once.
    await page.addInitScript(() => { const get = navigator.credentials.get.bind(navigator.credentials); navigator.credentials.get = (o) => { window.__before = document.querySelector('.nt-one')?.textContent; return get(o); }; });
    await page.goto(`${base}/`);
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 20000 });
    check((await door(base)).touches === 1, `${at}: opened: one touch, nothing pressed`);
    check(/^(Unlocking Novie|Novie wird entsperrt)$/.test(await page.evaluate(() => window.__before || '')), `${at}: and it said so first`, await page.evaluate(() => window.__before));
    check(page.url().endsWith('#/agents'), `${at}: the start page is hers`);
    const now = await order(page);
    check(now.join() === (size.phone ? 'diary,classic,agent,code,settings' : 'agent,classic,code,diary,make,settings'), `${at}: the order`, now);
    if (size.phone) check(await page.evaluate(() => { const r = document.querySelector('[data-phone-tab="agent"]').getBoundingClientRect(); return Math.abs(r.x + r.width / 2 - innerWidth / 2) <= 0.5; }), `${at}: she is in the middle`);
    await shot(page, '2-hello');
    const type = await page.evaluate(async (phone) => {
      await document.fonts.ready;
      const item = document.querySelector(phone ? '[data-phone-tab="agent"]' : '[data-slim-menu] [data-mode="agent"]'), next = document.querySelector(phone ? '[data-phone-tab="classic"]' : '[data-slim-menu] [data-mode="classic"]');
      const name = item.querySelector('.novie-sign + span'), other = next.querySelector('svg + span');
      return { own: getComputedStyle(name).fontFamily.includes('Kodchasan') && document.fonts.check('600 13px Kodchasan'), others: getComputedStyle(other).fontFamily.includes('Kodchasan'), sign: item.querySelector('svg').getBoundingClientRect().width - next.querySelector('svg').getBoundingClientRect().width, wide: item.offsetWidth - next.offsetWidth, tall: item.offsetHeight - next.offsetHeight };
    }, !!size.phone);
    check(type.own && !type.others && type.sign > 0 && type.sign <= 5 && type.tall === 0, `${at}: she stands out a little: her sign, her type, her place`, type);
    // A made-up talk of two days, longer than any screen here.
    const ago = (h) => new Date(Date.now() - h * 3600000).toISOString();
    const talk = [[27, 'him', 'Did the seed shop answer?'], [27, 'novie', 'Not yet. They open again tomorrow at nine.'], [26, 'him', 'The seeds are ordered, finally.'], [26, 'novie', 'Good. Basil goes first, in March. Tomatoes a little later, on the window sill.'], [25, 'him', 'How deep does basil go?'], [25, 'novie', 'Not deep at all. Press the seeds on, don’t cover them, and keep them light and warm.'], [5, 'him', 'And ferns?'], [5, 'novie', 'Two in the corner by the wall. They like it there: no sun, and the drip from the gutter.'], [4, 'him', 'Hey, what’s new?'], [4, 'novie', 'All quiet here.\n\nShall we go through the balcony list?'], [4, 'him', 'Later.'], [4, 'novie', 'Later it is.']];
    await door(base, { history: talk.map(([h, who, text], i) => ({ message: `m_${i}`, at: ago(h), who, text, cut: false, pictures: 0 })) });
    await page.reload(); await page.locator('[data-novie-said]').first().waitFor({ timeout: 20000 });
    check((await door(base)).touches === 1, `${at}: a reload within the 12 hours asks nothing`);
    await page.waitForTimeout(300); await shot(page, '3-opened');
    const had = await page.locator('[data-novie-said]').count();
    const box = page.locator('[data-novie-box]');
    if (!size.phone) check(await box.evaluate((e) => e === document.activeElement), `${at}: the box is ready to write in`);
    const say = async (text) => { await box.fill(text); await page.locator('[data-novie-send]').click(); };
    const answered = (n) => page.waitForFunction((k) => document.querySelectorAll('[data-novie-said]').length >= k && !document.querySelector('[data-novie-live]'), had + n, { timeout: 20000 });
    const asked = [];
    page.on('request', (r) => { if (r.method() !== 'GET' && /\/api\/agents\//.test(r.url())) asked.push(r.url()); });
    await say('What is up my dude'); await answered(1);
    await say('#tool What is my lemon tree called?');
    await page.locator('[data-novie-seen]').waitFor({ timeout: 8000 });
    await answered(2);
    check(asked.length === 0, `${at}: a hello makes no task`, asked);
    check(await page.locator('[data-novie-sign="awake"]').count() === 1, `${at}: awake: the sun is filled`);
    await fits(page, 'talk'); await shot(page, '3-talk');
    if (size.phone) await page.locator('[data-phone-tabs]').screenshot({ path: path.join(OUT, `${size.name}-${scheme}-bar.png`) });
    if (size.phone) {
      await page.locator('main [data-menu-button]').tap(); await page.waitForTimeout(600);
      await fits(page, 'menu');
    }
    await shot(page, '4-menu');
    if (size.phone) { await page.locator('[data-menu-close]').evaluate((b) => b.click()); await page.waitForTimeout(500); }
    await say('#slow tell me everything');
    await page.waitForFunction(() => /word6/.test(document.querySelector('[data-novie-live]')?.textContent || ''), null, { timeout: 8000 });
    await shot(page, '5-works');
    await page.locator('[data-novie-stop]').click(); await answered(3);
    // Her question, and something new below it: the line never lies over a button of the question, at any place of the page, with the keyboard open too.
    await say('#long tidy up');
    // He reads further up while it comes, so there is something new below.
    await page.waitForFunction(() => /I want/.test(document.querySelector('[data-novie-live]')?.textContent || ''), null, { timeout: 8000 });
    await page.locator('.nt-scroll').evaluate((el) => { el.scrollTop = 0; el.dispatchEvent(new Event('scroll')); });
    await page.locator('[data-novie-ask]').waitFor({ timeout: 8000 });
    for (const [what, width, height] of size.phone ? [['', size.width, size.height], [', keyboard open', size.width, Math.round(size.height * 0.55)]] : [['', 1440, 900], [', 1024 wide', 1024, 768], [', 820 wide', 820, 1180]]) {
      await page.setViewportSize({ width, height }); await page.waitForTimeout(200);
      if (size.phone) check(await page.evaluate(() => { const b = [...document.querySelectorAll('[data-phone-tabs] button')].map((x) => [...x.children].filter((c) => !c.classList.contains('sr-only')).map((c) => c.getBoundingClientRect())); const ends = b.map((r) => [Math.min(...r.map((q) => q.left)), Math.max(...r.map((q) => q.right))]); return ends.every((e, i) => e[0] >= 0 && e[1] <= innerWidth && (!i || e[0] >= ends[i - 1][1] + 2)); }), `${at}: the names of the bar keep apart${what}`);
      const seen = await page.evaluate(async () => {
        const el = document.querySelector('.nt-scroll'), over = []; const kinds = new Set(); let looks = 0;
        for (let y = 0; y < el.scrollHeight - el.clientHeight - 60; y += 40) {
          el.scrollTop = y; await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
          const pill = document.querySelector('[data-novie-below]')?.getBoundingClientRect();
          kinds.add(document.querySelector('[data-novie-below]')?.dataset.novieBelow);
          looks += 1; if (!pill) continue;
          for (const b of document.querySelectorAll('[data-novie-ask] button')) { const r = b.getBoundingClientRect(), view = el.getBoundingClientRect(), bottom = Math.min(r.bottom, view.bottom), top = Math.max(r.top, view.top); /* what is scrolled out of view isn't there to be covered */ if (bottom > top && r.left < pill.right && r.right > pill.left && top < pill.bottom - 0.5 && bottom > pill.top + 0.5) over.push([y, b.textContent.trim()]); }
        }
        return { over: over.slice(0, 5), kinds: [...kinds], looks };
      });
      check(seen.kinds.includes('new') && seen.over.length === 0, `${at}: the line below never covers a button of her question${what}`, seen);
      await page.evaluate(() => { const el = document.querySelector('.nt-scroll'), ask = document.querySelector('[data-novie-ask]'); el.scrollTop = Math.max(0, ask.offsetTop - el.clientHeight + 40); });
      await page.waitForTimeout(150); await shot(page, `8-question${what.replace(/\W+/g, '-')}`);
    }
    await page.setViewportSize({ width: size.width, height: size.height });
    await page.locator('[data-novie-deny]').click(); await answered(4);
    const touches = (await door(base)).touches;
    await door(base, { wakes: new Date().setHours(5, 0, 0, 0), novie: 'asleep' });
    await say('#asleep Remind me about the ferns tomorrow.');
    await page.locator('[data-novie-kept]').waitFor({ timeout: 6000 });
    check(await page.locator('[data-novie-sign="asleep"]').count() === 1, `${at}: asleep: the sun is empty`);
    await fits(page, 'asleep'); await shot(page, '6-asleep');
    await door(base, { novie: 'awake' });
    await page.reload(); await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 20000 });
    check((await door(base)).touches === touches, `${at}: a reload within the 12 hours asks nothing`);
    await page.goto(`${base}/#/agents/tasks`); await page.waitForTimeout(1200);
    await shot(page, '7-earlier');
    const words = await page.locator('main').innerText();
    check(!/\bagents?\b|workflow/i.test(words), `${at}: the old tasks' page without the old words`, (words.match(/.{0,30}(\bagents?\b|workflow).{0,30}/gi) || []).slice(0, 6));
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await one?.page.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-broken.png`) }).catch(() => {}); } finally { await one?.ctx.close().catch(() => {}); child.kill(); }
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try { await Promise.all(SIZES.map(async (size) => { for (const scheme of size.schemes) await walk(browser, size, scheme); })); } finally { await browser.close(); }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
