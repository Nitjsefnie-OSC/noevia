#!/usr/bin/env node
// Browser check, pictures and measurements of the dust behind Chat (src/v2/dust), on the stub server.
// - at rest not one frame: 60 s are counted, on a phone and on a computer
// - what a picture costs with the processor slowed down four times, and how much memory the canvas takes
// - true black where nothing is drawn; under words every pixel leaves the quietest text at 4.5:1 or more, in every theme, by night and by day
// - never in the way of a finger; steps back while something waits; goes and comes with the page; still with "reduce motion" and with the switch off
//   npm run build && QA_SHOTS=<dir> node qa/v2-dust.cjs
'use strict';
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { spawn } = require('node:child_process');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(__dirname, '..', '..', 'reports', 'dust'));
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const REST_MS = Number(process.env.QA_REST_MS || 60_000);
const PRESETS = ['burgundy', 'cobalt', 'terracotta', 'pine', 'slate', 'violet', 'espresso', 'rose', 'graphite', 'matcha'];
let passed = 0, failed = 0;
const check = (ok, what, seen) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${what}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };

async function stub() {
  const port = await new Promise((r) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => r(p)); }); });
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 100)); }
  throw new Error('stub server did not start');
}
/** Counts the dust's pictures and everybody's frames, and times the frames that drew dust. */
const COUNT = () => {
  window.qa = { pictures: 0, frames: 0, cost: [] };
  const clear = CanvasRenderingContext2D.prototype.clearRect;
  CanvasRenderingContext2D.prototype.clearRect = function counted(...a) { if (this.canvas.classList.contains('dust')) window.qa.pictures += 1; return clear.apply(this, a); };
  const raf = window.requestAnimationFrame.bind(window);
  window.requestAnimationFrame = (f) => { window.qa.frames += 1; return raf((t) => { const n = window.qa.pictures, from = performance.now(); f(t); if (window.qa.pictures > n) window.qa.cost.push(performance.now() - from); }); };
};
/** What is on the canvas: how much of it, and under the words how far the quietest text still stands out from the brightest pixel. */
const LOOK = () => {
  const c = document.querySelector('canvas.dust'), g = c.getContext('2d'), k = c.width / c.clientWidth, main = c.parentElement.getBoundingClientRect();
  const one = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgb = (v) => { one.clearRect(0, 0, 1, 1); one.fillStyle = v; one.fillRect(0, 0, 1, 1); return [...one.getImageData(0, 0, 1, 1).data].slice(0, 3); };
  const css = getComputedStyle(document.documentElement);
  const [bg, quiet] = ['--bg', '--text-subtle'].map((n) => rgb(css.getPropertyValue(n).trim()));
  const lum = (p) => { const [r, h, b] = p.map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)); return 0.2126 * r + 0.7152 * h + 0.0722 * b; };
  const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  // Every line of text there is, found another way than the page does it. What stands in a bubble has the bubble behind it.
  const marks = new Uint8Array(c.width * c.height), range = document.createRange();
  for (const root of document.querySelectorAll('.thread, .dock, .chat-home .suggest, .chat-home .greet')) {
    const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    while (walk.nextNode()) {
      const n = walk.currentNode;
      if (!n.nodeValue.trim() || n.parentElement.closest('.msg-u, .composer, .nv-approval, .sr-only')) continue;
      range.selectNodeContents(n);
      for (const r of range.getClientRects()) for (let y = Math.max(0, Math.floor((r.top - main.top) * k)); y < Math.min(c.height, (r.bottom - main.top) * k); y += 1) for (let x = Math.max(0, Math.floor((r.left - main.left) * k)); x < Math.min(c.width, (r.right - main.left) * k); x += 1) marks[y * c.width + x] = 1;
    }
  }
  const d = g.getImageData(0, 0, c.width, c.height).data;
  let drawn = 0, free = 0, worst = 99, under = 0;
  for (let y = 0; y < c.height; y += 1) for (let x = 0; x < c.width; x += 1) {
    const o = (y * c.width + x) * 4, a = d[o + 3] / 255;
    if (!a) continue;
    drawn += 1;
    const p = [0, 1, 2].map((i) => d[o + i] * a + bg[i] * (1 - a));
    if (marks[y * c.width + x]) { under += 1; worst = Math.min(worst, ratio(quiet, p)); } else free = Math.max(free, Math.abs(lum(p) - lum(bg)));
  }
  return { share: drawn / (c.width * c.height), under, worst: Math.round(worst * 100) / 100, plain: Math.round(ratio(quiet, bg) * 100) / 100, free, bg: bg.join(), megabytes: Math.round((c.width * c.height * 4) / 1e5) / 10, on: 'on' in c.dataset };
};
const settled = async (page, most = 15_000) => { for (let last = -1, same = 0, t = 0; t < most; t += 250) { const n = await page.evaluate(() => window.qa.pictures); same = n === last ? same + 1 : 0; last = n; if (same >= 4) return true; await page.waitForTimeout(250); } return false; };

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const open = async (on, size, scheme, more = {}) => {
    const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, deviceScaleFactor: 2, colorScheme: scheme, isMobile: !!size.phone, hasTouch: !!size.phone, reducedMotion: 'no-preference', ...more });
    await ctx.request.post(`${on.base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
    await ctx.addInitScript(COUNT);
    const page = await ctx.newPage();
    const wrong = [];
    page.on('pageerror', (e) => wrong.push(String(e)));
    const to = async (hash) => { await page.evaluate((h) => { window.location.hash = h; }, hash); };
    return { ctx, page, wrong, to };
  };
  const phone = { name: 'phone', width: 393, height: 852, phone: true }, computer = { name: 'computer', width: 1440, height: 900 };

  const pictures = async (size, scheme) => {
    const on = await stub(), at = `${size.name}/${scheme}`;
    try {
      const { ctx, page, wrong, to } = await open(on, size, scheme);
      const shot = (name) => page.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-${name}.png`) });
      await page.goto(`${on.base}/ui-v2.html#/chat`);
      await page.locator('canvas.dust[data-on]').waitFor({ state: 'attached', timeout: 20_000 });
      check(await settled(page), `${at}: a new chat settles`);
      await shot('1-new');
      const first = await page.evaluate(LOOK);
      check(scheme === 'light' || first.bg === '0,0,0', `${at}: the page is true black`, first.bg);
      check(first.share > 0.0005 && first.share < 0.04, `${at}: most of it is nothing at all`, first);
      // The first words of a new chat: it rises.
      const home = page.locator('.home-box textarea');
      await home.fill('Ferns it is.');
      await home.press(size.phone ? 'Control+Enter' : 'Enter');
      if (await home.count() && await home.inputValue().catch(() => '')) await page.getByRole('button', { name: /^Send/ }).first().click();
      await page.locator('.thread').waitFor();
      await page.waitForTimeout(3000);
      check(await settled(page), `${at}: a first answer settles`);
      await shot('2a-first');
      const begun = await page.evaluate(LOOK);
      check(begun.free > (scheme === 'light' ? 0.3 : 0.3) && begun.worst >= 4.5, `${at}: beside the words the planet can be seen, on them they read`, begun);
      await to('#/chat/qa-c1');
      await page.locator('.thread').waitFor();
      await page.waitForTimeout(600);
      check(await settled(page), `${at}: an open chat settles`);
      await shot('2-chat');
      const chat = await page.evaluate(LOOK);
      check(chat.worst >= 4.5, `${at}: text under dust reads at 4.5:1 or more`, chat);
      const hit = await page.evaluate(() => { const c = document.querySelector('canvas.dust').getBoundingClientRect(); const seen = []; for (let y = 0.1; y < 1; y += 0.1) for (let x = 0.1; x < 1; x += 0.1) { const e = document.elementFromPoint(c.left + c.width * x, c.top + c.height * y); if (e?.classList.contains('dust')) seen.push([x, y]); } return seen; });
      check(hit.length === 0, `${at}: nothing can touch it`, hit);
      await to('#/chat/qa-c2');
      await page.locator('[data-approval="open"]').first().waitFor({ timeout: 10_000 });
      await settled(page);
      await shot('3-waiting');
      const waits = await page.evaluate(LOOK);
      await to('#/chat/qa-c1');
      await page.waitForTimeout(600);
      await settled(page);
      check(waits.on && waits.free < (scheme === 'light' ? 0.3 : 0.035) && chat.free > waits.free * 1.5, `${at}: it steps back while something waits`, { waits, chat });
      const box = page.locator('.dock textarea');
      for (let i = 0; i < 5; i += 1) {
        await box.fill(`QA synthetic message ${i}: ${'a balcony wants ferns, ivy and a little patience. '.repeat(size.phone ? 7 : 22)}`);
        await box.press(size.phone ? 'Control+Enter' : 'Enter');
        if (await box.inputValue()) await page.getByRole('button', { name: /^Send/ }).first().click();
        await page.waitForTimeout(500);
        await page.waitForFunction(() => !document.querySelector('[aria-label^="Stop"]'), null, { timeout: 30_000 }).catch(() => {});
      }
      await page.waitForTimeout(800);
      check(await settled(page), `${at}: a long chat settles`);
      await shot('4-long');
      const long = await page.evaluate(LOOK);
      check(long.under > 0 && long.worst >= 4.5, `${at}: a long chat over the planet reads at 4.5:1 or more`, long);
      if (size.phone) for (const preset of PRESETS) {
        await page.evaluate((id) => { const d = document.documentElement.dataset; if (id === 'burgundy') delete d.preset; else d.preset = id; }, preset);
        await page.waitForTimeout(250);
        const p = await page.evaluate(LOOK);
        check(p.under > 50 && p.worst >= 4.5, `${at}: ${preset}: ${p.worst}:1 under words (${p.plain}:1 without)`, p);
      }
      await page.evaluate(() => { delete document.documentElement.dataset.preset; });
      // Scrolled up and down again, it is as before and still again.
      await page.locator('.thread').evaluate((e) => { let s = e; while (s && s.scrollHeight <= s.clientHeight + 1) s = s.parentElement; s.scrollTop = 0; });
      await page.waitForTimeout(300);
      check((await page.evaluate(LOOK)).worst >= 4.5 && await settled(page), `${at}: scrolled up it reads as well, and stops`);
      // To another page and back: it goes, and comes again.
      await to('#/projects');
      await page.waitForTimeout(1500);
      check(await page.locator('canvas.dust[data-on]').count() === 0 && await settled(page, 3000), `${at}: gone with the page, and nothing runs`);
      await to('#/chat');
      for (const [i, ms] of [500, 500, 600].entries()) { await page.waitForTimeout(ms); await shot(`5-coming-${i + 1}`); }
      check(await settled(page), `${at}: it has gathered again`);
      check(wrong.length === 0, `${at}: no errors`, wrong);
      await ctx.close();
    } finally { on.child.kill(); }
  };

  const rest = async (size) => {
    const on = await stub();
    try {
      const { ctx, page } = await open(on, size, 'dark');
      await page.goto(`${on.base}/ui-v2.html#/chat/qa-c1`);
      await page.locator('.thread').waitFor({ timeout: 20_000 });
      await page.waitForTimeout(4000);
      await settled(page);
      const from = await page.evaluate(() => ({ ...window.qa }));
      await page.waitForTimeout(REST_MS);
      const till = await page.evaluate(() => ({ ...window.qa }));
      check(till.pictures === from.pictures, `rest/${size.name}: ${till.pictures - from.pictures} pictures of dust in ${REST_MS / 1000} s`);
      check(till.frames === from.frames, `rest/${size.name}: ${till.frames - from.frames} frames asked for by the whole page`);
      await ctx.close();
    } finally { on.child.kill(); }
  };

  const cost = async (size) => {
    const on = await stub();
    try {
      const { ctx, page, to } = await open(on, size, 'dark');
      const cdp = await ctx.newCDPSession(page);
      await page.goto(`${on.base}/ui-v2.html#/projects`);
      await page.waitForTimeout(2500);
      await cdp.send('Emulation.setCPUThrottlingRate', { rate: 4 });
      await page.evaluate(() => { window.qa.cost = []; });
      await to('#/chat/qa-c1');
      await page.waitForTimeout(6000);
      const all = await page.evaluate(() => window.qa.cost), sorted = all.slice(1).sort((a, b) => a - b), q = (p) => Math.round((sorted[Math.floor((sorted.length - 1) * p)] ?? 0) * 10) / 10;
      const m = await page.evaluate(LOOK);
      check(all.length > 20 && q(0.95) < 16, `cost/${size.name}, processor 4x slower: first picture ${Math.round(all[0])} ms (the shapes are made then), after it half within ${q(0.5)} ms, 95 of 100 within ${q(0.95)} ms, ${all.length} pictures; canvas ${m.megabytes} MB`);
      await ctx.close();
    } finally { on.child.kill(); }
  };

  const still = async () => {
    const on = await stub();
    try {
      for (const [name, more, off] of [['reduce motion', { reducedMotion: 'reduce' }, false], ['switch off', {}, true]]) {
        const { ctx, page, to } = await open(on, phone, 'dark', more);
        await page.goto(`${on.base}/ui-v2.html#/settings/appearance`);
        if (off) {
          const s = page.getByTestId('settings-moving-background');
          await s.waitFor({ timeout: 15_000 });
          await s.evaluate((e) => e.scrollIntoView({ block: 'center' }));
          await page.waitForTimeout(300);
          await page.screenshot({ path: path.join(OUT, 'phone-dark-6-switch.png') });
          await s.tap();
        }
        await page.waitForTimeout(400);
        const n = await page.evaluate(() => window.qa.pictures);
        await to('#/chat/qa-c1');
        await page.locator('.thread').waitFor();
        await page.waitForTimeout(3500);
        const drawn = await page.evaluate(() => window.qa.pictures) - n;
        check(drawn >= 1 && drawn <= 12 && (await page.evaluate(LOOK)).on, `${name}: a still picture, ${drawn} drawn while the page was put together`);
        await ctx.close();
      }
      const { ctx, page } = await open(on, phone, 'dark', { forcedColors: 'active' });
      await page.goto(`${on.base}/ui-v2.html#/chat/qa-c1`);
      await page.locator('.thread').waitFor();
      check(!(await page.locator('canvas.dust').isVisible()), 'forced colours: nothing behind the words');
      await ctx.close();
    } finally { on.child.kill(); }
  };
  try {
    const all = await Promise.allSettled([pictures(phone, 'dark'), pictures(phone, 'light'), pictures(computer, 'dark'), pictures(computer, 'light'), rest(phone), rest(computer), still()]);
    // Alone, so nothing else takes the processor.
    for (const size of [phone, computer]) all.push(...await Promise.allSettled([cost(size)]));
    for (const r of all) if (r.status === 'rejected') check(false, `stopped: ${String(r.reason).slice(0, 400)}`);
  } finally { await browser.close(); }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
