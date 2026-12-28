#!/usr/bin/env node
// The thinking level in Chat's model menu is one slider (StepSlider.tsx): it slides, rests on a level there is, is set once when it is let go, and the rest
// of the menu is what it was. With QA_FILM=1 only a short film of it: film-chat/*.jpg with frames.txt for ffmpeg, and still-chat.png.
//   npm run build && QA_SHOTS=<dir> node qa/v2-thinking-slider.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, msg) => {
  if (!ok) failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};


async function startStub() {
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_PER_CHAT_MODEL: '1', QA_AI_PANE: '1' },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base };
    } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, `${name}.png`);
  await p.screenshot({ path: file, fullPage: false });
  console.log(`SHOT: ${file}`);
};

async function signIn(p, user = 'qa-member') {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(user);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1000);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(600);
  }
}

const SIZES = [
  { name: '393', width: 393, height: 852, phone: true, schemes: ['dark', 'light'] },
  { name: '320-de', width: 320, height: 640, phone: true, schemes: ['dark', 'light'], locale: 'de-DE' },
  { name: '1440', width: 1440, height: 900, schemes: ['dark', 'light'] },
];
const slider = '[data-step-slider]', chip = '.composer [data-control="model"] button';

async function openChat(browser, base, size, scheme, motion = 'reduce') {
  const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, colorScheme: scheme, isMobile: !!size.phone, hasTouch: !!size.phone, deviceScaleFactor: size.phone ? 2 : 1, reducedMotion: motion, locale: size.locale || 'en-US' });
  await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
  if (size.locale) await ctx.route('**/api/auth/session', async (r) => { const res = await r.fetch(); const b = await res.json(); if (b.user) b.user.locale = size.locale; await r.fulfill({ response: res, json: b }); });
  const p = await ctx.newPage(), puts = [];
  p.on('pageerror', (e) => check(false, `${size.name}/${scheme}: page error ${String(e).slice(0, 160)}`));
  p.on('request', (r) => { if (r.method() === 'PUT' && r.url().includes('/api/reasoning-settings')) puts.push(JSON.parse(r.postData()).default); });
  await fetch(`${base}/api/auth/login/password`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'qa-v2', password: 'qa-v2-password' }) }).catch(() => {});
  await p.goto(`${base}/ui-v2.html#/chat`);
  await signIn(p, 'qa-v2');
  await p.goto(`${base}/ui-v2.html#/chat`);
  await p.locator(chip).waitFor({ timeout: 15000 });
  return { ctx, p, puts };
}

async function walk(browser, size, scheme) {
  const at = `${size.name}/${scheme}`, de = !!size.locale, [low, auto, high] = de ? [/Niedrig/, /Auto/, /Hoch/] : [/Low/, /Auto/, /High/];
  const { child, base } = await startStub();
  const { ctx, p, puts } = await openChat(browser, base, size, scheme);
  try {
    await p.locator(chip).click(); await p.locator(slider).waitFor({ timeout: 8000 }); await p.waitForTimeout(700);
    const words = p.locator(size.phone ? '[data-mobile-effort-trigger]' : '[data-effort-level]');
    check(await p.locator('[data-step]').count() === 3 && auto.test(await words.innerText()), `${at}: a dot for each of the three levels, and Auto is set`);
    check(await p.evaluate(() => { const a = document.querySelector('.step-apart').getBoundingClientRect(), k = document.querySelector('.step-knob').getBoundingClientRect(), t = document.querySelector('.step-track').getBoundingClientRect(), f = document.querySelector('.step-fill').getBoundingClientRect(); return t.left - a.right >= 4 && k.left >= a.left && k.right <= a.right && f.right <= t.left && !!document.querySelector('.step-sign[data-on] svg') && Math.abs(document.querySelector('.step-sign svg').getBoundingClientRect().left + 9 - (k.left + k.right) / 2) <= 1; }), `${at}: Auto stands apart, and the track is empty while it is set`);
    check(await p.locator('[data-model-picker] [data-provider-rail]').count() === 1 && await p.locator('[data-model-picker] input[type="search"]').count() === 1 && await p.locator('[data-model-picker] [data-star-toggle]').count() > 0, `${at}: the rail, the favourites and the search are there as before`);
    const fits = async (what) => {
      const l = await p.evaluate(() => {
        const s = document.querySelector('[data-step-slider]').getBoundingClientRect(), c = document.querySelector('[data-effort-column]').getBoundingClientRect(), n = document.querySelector('.step-knob').getBoundingClientRect();
        return { over: document.documentElement.scrollWidth - innerWidth, in: s.left >= c.left && s.right <= c.right && n.left >= s.left && n.right <= s.right && s.bottom <= innerHeight, h: s.height, cut: [...document.querySelectorAll('[data-effort-column] span, [data-effort-column] p')].filter((e) => e.getClientRects().length && e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).display !== 'inline').map((e) => e.textContent) };
      });
      check(l.over <= 0 && l.in && l.h >= 44 && !l.cut.length, `${at}: ${what}: whole, in its place, big enough (${JSON.stringify(l)})`);
    };
    await fits('open'); await shot(p, `slider-${size.name}-${scheme}-1-open`);
    const r = await p.locator(slider).boundingBox(), y = r.y + r.height / 2, own = r.x + 24, x = (v) => r.x + 78 + v * (r.width - 102); // Auto's own place, and the track
    await p.mouse.move(own, y); await p.mouse.down(); await p.mouse.move(x(0.4), y, { steps: 4 }); await p.mouse.move(x(0.86), y, { steps: 4 });
    check(puts.length === 0 && high.test(await words.innerText()), `${at}: while it slides the menu says where it would rest, and nothing is set`);
    await shot(p, `slider-${size.name}-${scheme}-2-sliding`);
    await p.mouse.up(); await p.waitForTimeout(500);
    const knob = async () => { const b = await p.locator('.step-knob').boundingBox(); return b.x + b.width / 2; };
    check(JSON.stringify(puts) === '["high"]' && Math.abs(await knob() - x(1)) <= 1.5, `${at}: let go, it rests on High and that is set once (${JSON.stringify(puts)})`);
    await fits('high'); await shot(p, `slider-${size.name}-${scheme}-3-high`);
    await p.mouse.click(x(0), y); await p.waitForTimeout(500);
    check(puts.at(-1) === 'low' && low.test(await words.innerText()), `${at}: a press on a dot goes there`);
    await fits('low'); await shot(p, `slider-${size.name}-${scheme}-4-low`);
    await p.locator(slider).focus(); await p.keyboard.press('Home'); await p.keyboard.press('End'); await p.waitForTimeout(800);
    check(puts.length === 3 && puts.at(-1) === 'high' && high.test(await p.locator(slider).getAttribute('aria-valuetext')), `${at}: keys: two presses are one choice, and a screen reader hears its name (${JSON.stringify(puts)})`);
    await shot(p, `slider-${size.name}-${scheme}-5-focus`);
    await p.route('**/api/reasoning-settings', (route) => (route.request().method() === 'PUT' ? route.fulfill({ status: 503, body: '{}' }) : route.continue()));
    await p.mouse.click(own, y); await p.locator('[data-model-picker] [role="alert"]').waitFor({ timeout: 5000 }); await p.waitForTimeout(300);
    check(Math.abs(await knob() - x(1)) <= 1.5 && high.test(await words.innerText()), `${at}: refused: it says so, and the knob is back at what is set`);
    await p.keyboard.press('Escape'); await p.waitForTimeout(700);
    check(await p.locator(slider).count() === 0, `${at}: Escape closes the menu`);
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]} [set: ${puts.join()}; ${await p.evaluate(() => { const s = document.querySelector('[data-step-slider]'); return s ? `${s.getAttribute('aria-valuetext')}, ${s.getAttribute('aria-disabled') ? 'waiting for the server' : 'at rest'}` : 'no slider'; }).catch(() => '')}]`); await shot(p, `slider-${size.name}-${scheme}-broken`).catch(() => {}); } finally { await ctx.close(); await stopStub(child); }
}

/** Set to Auto and opened again: the level must still be there, or nobody gets away from Auto. In a new chat, a running one and a project's, after a reload each. */
async function stays(browser, size) {
  const at = `${size.name}: on Auto`, { child, base } = await startStub(), { ctx, p, puts } = await openChat(browser, base, size, 'dark');
  try {
    const work = await p.evaluate(async () => (await fetch('/api/workspace')).json());
    const inProject = work.projects.find((x) => x.chats?.length)?.chats[0].id, running = work.freeChats[0]?.id;
    check(!!inProject && !!running, `${at}: the made-up server has a running chat and a project's`);
    for (const [what, hash] of [['new chat', '#/chat'], ['running chat', `#/chat/${running}`], ['project chat', `#/chat/${inProject}`]]) {
      await p.goto(`${base}/ui-v2.html${hash}`); await p.reload(); await p.locator(chip).waitFor({ timeout: 15000 }); await p.waitForTimeout(600);
      await p.locator(chip).click(); await p.locator('[data-model-picker]').waitFor({ timeout: 8000 }); await p.waitForTimeout(900);
      const there = await p.locator(slider).count() === 1 && await p.locator(slider).isVisible();
      check(there && (await p.locator(slider).getAttribute('aria-valuetext')) === 'Auto', `${at}, ${what}: the thinking level is there`);
      if (size.phone) check(await p.locator('[data-mobile-options]').count() === 1 && await p.evaluate(() => { const o = document.querySelector('[data-mobile-options]')?.getBoundingClientRect(), f = document.querySelector('.model-picker-mobile-search')?.getBoundingClientRect(); return !!o && !!f && o.height > 80 && o.bottom <= f.top + 2 && f.bottom <= innerHeight; }), `${at}, ${what}: the options stand whole above "Find a model"`);
      await shot(p, `stays-${size.name}-${what.replace(' ', '-')}`);
      if (there && what === 'new chat') { // away from Auto and back, as on the live server
        await p.locator(slider).focus(); await p.keyboard.press('End'); await p.waitForTimeout(700); await p.keyboard.press('Home'); await p.waitForTimeout(700);
        check(puts.join() === 'high,default', `${at}, ${what}: High, and back to Auto (${puts.join()})`);
      }
    }
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await shot(p, `stays-${size.name}-broken`).catch(() => {}); } finally { await ctx.close(); await stopStub(child); }
}

/** Open, slide, snap, close. The dot is the finger; only this script draws it. */
async function film(browser) {
  const OUT = SHOTS || path.join(ROOT, 'qa-shots'), dir = path.join(OUT, 'film-chat');
  fs.rmSync(dir, { recursive: true, force: true }); fs.mkdirSync(dir, { recursive: true });
  const { child, base } = await startStub();
  const { ctx, p } = await openChat(browser, base, { width: 393, height: 852, phone: true }, 'dark', 'no-preference');
  try {
    await p.waitForTimeout(500);
    await p.evaluate(() => { const f = document.createElement('i'); f.id = 'finger'; f.style.cssText = 'position:fixed;left:-22px;top:-22px;width:44px;height:44px;border-radius:50%;background:#fff;opacity:0;pointer-events:none;z-index:99999;transition:opacity .15s'; document.documentElement.append(f);
      addEventListener('pointermove', (e) => { f.style.transform = `translate(${e.clientX}px,${e.clientY}px)`; }, true); addEventListener('pointerdown', () => { f.style.opacity = '.35'; }, true); addEventListener('pointerup', () => { f.style.opacity = '0'; }, true); });
    const cdp = await ctx.newCDPSession(p), frames = [];
    cdp.on('Page.screencastFrame', ({ data, metadata, sessionId }) => { frames.push({ at: metadata.timestamp, data }); void cdp.send('Page.screencastFrameAck', { sessionId }).catch(() => {}); });
    await cdp.send('Page.startScreencast', { format: 'jpeg', quality: 92, everyNthFrame: 1 });
    const rest = (ms) => p.waitForTimeout(ms);
    const w = await p.locator(chip).boundingBox();
    await rest(500); await p.mouse.move(w.x + w.width / 2, w.y + w.height / 2); await p.mouse.down(); await rest(110); await p.mouse.up();
    await p.locator(slider).waitFor({ timeout: 5000 }); await rest(1100);
    const r = await p.locator(slider).boundingBox(), y = r.y + r.height / 2, own = r.x + 24, x = (v) => r.x + 78 + v * (r.width - 102);
    const slide = async (from, to, ms) => { const n = Math.round(ms / 16); for (let i = 1; i <= n; i += 1) { const k = i / n, e = k * k * (3 - 2 * k); await p.mouse.move(x(from + (to - from) * e), y); await rest(12); } };
    await p.mouse.move(own, y); await p.mouse.down(); await rest(140); await slide((own - x(0)) / (r.width - 102), 0.84, 800); await rest(60); await p.mouse.up(); await rest(750);
    await p.screenshot({ path: path.join(OUT, 'still-chat.png') });
    await p.mouse.move(x(1), y); await p.mouse.down(); await rest(80); await slide(1, 0.12, 700); await p.mouse.up(); await rest(700);
    await p.mouse.move(190, 60); await p.mouse.down(); await rest(80); await p.mouse.up(); await rest(1000);
    check(await p.locator(slider).count() === 0, `film: closed at the end`);
    await cdp.send('Page.stopScreencast');
    const list = [];
    frames.forEach((f, i) => { const file = `${String(i).padStart(4, '0')}.jpg`; fs.writeFileSync(path.join(dir, file), Buffer.from(f.data, 'base64')); list.push(`file '${file}'`, `duration ${Math.max(0.001, (frames[i + 1]?.at ?? f.at + 0.6) - f.at).toFixed(4)}`); });
    list.push(`file '${String(frames.length - 1).padStart(4, '0')}.jpg'`);
    fs.writeFileSync(path.join(dir, 'frames.txt'), `${list.join('\n')}\n`);
    check(frames.length > 60, `film: ${frames.length} pictures in ${(frames.at(-1).at - frames[0].at).toFixed(1)} s`);
  } catch (e) { check(false, `film: ${String(e).split('\n')[0]}`); } finally { await ctx.close(); await stopStub(child); }
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    if (process.env.QA_FILM === '1') await film(browser);
    else {
      await Promise.all([{ name: '390', width: 390, height: 844, phone: true }, { name: '320', width: 320, height: 640, phone: true }, { name: '1440', width: 1440, height: 900 }].map((size) => stays(browser, size)));
      if (process.env.QA_ONLY !== 'stays') await Promise.all(SIZES.map(async (size) => { for (const scheme of size.schemes) await walk(browser, size, scheme); }));
    }
  } finally { await browser.close(); }
  process.exit(failed ? 1 : 0);
})();
