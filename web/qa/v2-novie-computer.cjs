#!/usr/bin/env node
// Browser check and screenshots of "Novie's computer" (#/workspace/novie-computer), on the stub server's drawn screen.
// - reached by hand: the Agents menu, on a computer and on a phone; nowhere to be found when the server doesn't offer it
// - the picture has colour and moves, keeps its shape, fits, and nothing scrolls sideways, at five sizes in light and dark
// - a tap says "You're only watching"; keys, clicks and the wheel send nothing beyond "next picture"
// - "Take over": the frame, the buttons and the words; clicks, keys, a phone's keyboard and Paste arrive as messages on the other line, at the right place, also
//   zoomed in and moved, with a mouse and with fingers; the warning, giving back, and why she has it again. The passkey itself is not here (a real hand: bins/novie-hand)
// - "Zoom in" can be scrolled; every reason for no picture has its words, and the page comes back by itself
// - nothing of her picture is cut off: its corners on the glass, also beside a notch, a home bar and a phone's round corners (QA_ONLY=corners runs this alone)
// - no console error, no request elsewhere
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(__dirname, '..', '..', 'reports', 'novie-computer'));
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core');
const SIZES = [
  { name: '1280x720', width: 1280, height: 720 }, { name: '1440x900', width: 1440, height: 900 },
  { name: '390x844', width: 390, height: 844, phone: true }, { name: '568x320', width: 568, height: 320, phone: true },
  { name: '820x1180', width: 820, height: 1180, touch: true },
];
const ADDRESS = '#/workspace/novie-computer';
let failed = 0, passed = 0;
const check = (ok, what, seen) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${what}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };

async function stub(mode) {
  const port = takePort();
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'novies-place', QA_NOVIE_SCREEN: mode }, stdio: 'ignore' });
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 100)); }
  throw new Error('stub server did not start');
}
const ask = async (base, body) => (await fetch(`${base}/api/qa-novie-screen`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })).json();
const say = async (base, mode) => (await ask(base, { mode })).heard;
/** What the page said to the hand since the last time, without "still here". */
const hand = async (base, word) => (await ask(base, { hand: word })).hand.filter((m) => m !== '050000');
const pointer = (m) => ({ x: parseInt(m.slice(6, 10), 16), y: parseInt(m.slice(10, 14), 16), buttons: parseInt(m.slice(14), 16) });
const words = (all) => all.filter((m) => m.startsWith('04')).map((m) => Buffer.from(m.slice(6), 'hex').toString()).join('');

async function signIn(page) {
  await page.locator('.slim-menu, textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ timeout: 30000 });
  if (await page.locator('.slim-menu, textarea').count()) return;
  const use = page.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await page.locator('input[autocomplete^="username"]').fill('qa-v2');
  await page.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await page.locator('button[type=submit]').click();
  await page.waitForTimeout(1200);
  const later = page.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
}
/** Colours on a coarse grid of the picture, as one text. */
const look = (page) => page.evaluate(() => {
  const c = document.querySelector('.her-screen-picture canvas');
  if (!c) return null;
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  const at = [];
  for (let y = 5; y < c.height; y += 10) for (let x = 5; x < c.width; x += 10) { const o = (y * c.width + x) * 4; at.push(`${d[o]},${d[o + 1]},${d[o + 2]}`); }
  return { width: c.width, height: c.height, colours: new Set(at).size, all: at.join(' ') };
});
const place = (page) => page.evaluate(() => {
  const r = (q) => { const b = document.querySelector(q)?.getBoundingClientRect(); return b ? { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom } : null; };
  return { frame: r('.her-screen-frame'), canvas: r('.her-screen-picture canvas'), room: r('.her-screen-room'), zoom: r('.her-screen-zoom'), over: document.documentElement.scrollWidth - document.documentElement.clientWidth, w: innerWidth, h: innerHeight, line: (() => { const l = r('.waiting-line'); return l && l.w > l.h ? l.h : 0; })() };
});
const live = (page) => page.locator('[data-novie-computer="live"]').waitFor({ timeout: 20000 });

async function takeOver(page, ctx, on, size, at, shot) {
  const touch = size.phone || size.touch;
  const go = page.locator('.her-screen-go');
  const status = () => page.locator('.her-screen-line').innerText();
  const note = () => page.locator('.her-screen-note').innerText();
  const settle = () => page.waitForTimeout(250);
  const tapAt = (x, y) => (touch ? page.touchscreen.tap(x, y) : page.mouse.click(x, y));
  const before = page.locator('.her-screen-before');
  check((await before.innerText()).startsWith("Programs on Novie's computer can see what you type there") && await before.evaluate((e) => e.getBoundingClientRect().bottom <= innerHeight), `${at}: says who can see what he types, before he starts`);
  await hand(on.base, 'wait');
  await go.click();
  await settle();
  check((await go.innerText()).includes('Asking for your passkey'), `${at}: asks for the passkey`);
  await hand(on.base, JSON.stringify({ yours: 300 }));
  await page.locator('[data-has-it="mine"]').waitFor();
  await page.waitForTimeout(500);
  // A phone on its side has room for one of two: until when, or, the first time, how the fingers work.
  const low = touch && size.height <= 480;
  check((await status()).startsWith(low ? 'You have it' : 'You have it. It goes back to Novie after 5 minutes'), `${at}: says that he has it, and until when`, await status());
  if (touch) check(await page.locator('.her-screen-note').evaluate((e) => e.textContent.startsWith('Pinch to zoom') && e.scrollHeight <= e.clientHeight + 1 && e.getBoundingClientRect().bottom <= innerHeight), `${at}: how the fingers work, all of it`);
  await shot('mine');
  const p = await place(page);
  const act = await page.locator('.her-screen-act button:visible').evaluateAll((all) => all.map((b) => { const r = b.getBoundingClientRect(); return { text: b.textContent.trim(), w: r.width, h: r.height, right: r.right, bottom: r.bottom, x: r.x }; }));
  check(act.map((b) => b.text).join() === (touch ? 'Give back to Novie,Keyboard,Paste' : 'Give back to Novie,Paste'), `${at}: the buttons`, act);
  check(act.every((b) => b.x >= 0 && b.right <= p.w + 1 && b.bottom <= p.h + 1 && (!size.phone || (b.h >= 44 && b.w >= 44))), `${at}: all of them on the page and big enough`, act);
  // The line that something waits stands above her page and takes its height from the picture, which is 1.6 times as wide as high.
  check(p.over <= 1 && p.frame.bottom <= p.h && p.frame.w > size.width * (size.height < 400 ? 0.55 : 0.6) - (size.width > size.height ? p.line * 1.6 : 0), `${at}: the picture is all there`, p);

  await hand(on.base);
  const [cx, cy] = [p.canvas.x + p.canvas.w / 4, p.canvas.y + p.canvas.h / 2];
  await tapAt(cx, cy);
  await settle();
  const click = (await hand(on.base)).filter((m) => m.startsWith('02')).map(pointer);
  const slack = 1280 / p.canvas.w + 1;
  check(click.some((m) => m.buttons === 1) && click.at(-1)?.buttons === 0 && click.every((m) => Math.abs(m.x - 320) <= slack && Math.abs(m.y - 400) <= slack), `${at}: a click arrives where he put it`, click);
  if (touch) {
    await page.locator('.her-screen-touch').click();
    await page.keyboard.insertText('Hi there');
    await settle();
    check(words(await hand(on.base)) === 'Hi there', `${at}: the phone's keyboard types`);
    await tapAt(cx, cy);
    await settle();
    check(await page.evaluate(() => document.activeElement?.classList.contains('her-screen-keys')), `${at}: a tap on the picture keeps the keyboard open`);
    await hand(on.base);
    await shot('typing');
    await page.locator('.her-screen-touch').click();
  } else {
    await page.keyboard.press('Shift+A');
    await page.mouse.wheel(0, 120);
    await settle();
    const got = await hand(on.base);
    check(got.includes('0300050000004101') && got.includes('0300050000004100'), `${at}: a key arrives, down and up`, got);
    check(got.filter((m) => m.startsWith('02')).some((m) => pointer(m).buttons === 16), `${at}: the wheel arrives`, got);
    await page.keyboard.press('Tab');
    await settle();
    check((await hand(on.base)).includes('030005' + '0000ff09' + '01'), `${at}: Tab goes to her computer`);
    await page.keyboard.press('Shift+Escape');
    check(await go.evaluate((b) => b === document.activeElement), `${at}: Shift+Esc leads out to the button`);
  }
  await ctx.grantPermissions(['clipboard-read', 'clipboard-write'], { origin: on.base });
  await page.evaluate(() => navigator.clipboard.writeText('pasted ä'));
  await page.getByRole('button', { name: 'Paste' }).click();
  await settle();
  check(words(await hand(on.base)) === 'pasted ä', `${at}: Paste types it`);

  if (p.zoom && !touch) {
    await page.locator('.her-screen-zoom').click();
    await settle();
    const n = await place(page);
    await hand(on.base);
    const mid = [n.canvas.x + n.canvas.w / 2, n.canvas.y + n.canvas.h / 2];
    await tapAt(...mid);
    await settle();
    const before = (await hand(on.base)).filter((m) => m.startsWith('02')).map(pointer).at(-1);
    { await page.mouse.move(...mid); await page.mouse.down(); await page.mouse.move(mid[0] - 60, mid[1] - 40, { steps: 6 }); await page.mouse.up(); await settle(); await hand(on.base); await tapAt(...mid); await settle(); const after = (await hand(on.base)).filter((m) => m.startsWith('02')).map(pointer).at(-1); check(after && before && (after.x - before.x > 30 || after.y - before.y > 30), `${at}: nearer, dragging moves the part that is seen`, { before, after }); }
    check(before && Math.abs(before.x - n.canvas.w / 2) < 3 && n.canvas.w <= n.room.w + 1, `${at}: nearer, one point is one point`, { before, n });
    await shot('mine-near');
    await page.locator('.her-screen-zoom').click();
    await settle();
  }

  if (touch) {
    // One finger over the picture scrolls there; held first, it drags. It must not pull the phone's menu in.
    const cdp = await ctx.newCDPSession(page);
    const finger = (type, x) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y: cy }] });
    for (const held of [false, true]) {
      await hand(on.base);
      await finger('touchStart', cx);
      if (held) await page.waitForTimeout(600);
      for (let i = 1; i <= 8; i += 1) { await finger('touchMove', cx + i * 14); await page.waitForTimeout(20); }
      await finger('touchEnd');
      await page.waitForTimeout(500);
      const got = (await hand(on.base)).filter((m) => m.startsWith('02')).map(pointer);
      if (held) check(got.some((m) => m.buttons === 1) && got.at(-1)?.buttons === 0 && got.at(-1).x > got[0].x + 50, `${at}: a held finger drags on her screen`, got);
      else check(got.some((m) => m.buttons === 32) && got.every((m) => m.buttons === 0 || m.buttons === 32), `${at}: a finger scrolls, without a click`, got);
    }
    check(await page.evaluate(() => { const m = document.querySelector('.phone-menu'); return !m || m.inert; }), `${at}: and the phone's menu stays away`);
  }
  await hand(on.base, JSON.stringify({ soon: 30 }));
  await settle();
  check(/^Goes back to Novie in (30|29) s\. Touch the picture/.test(await status()), `${at}: warns before the end`, await status());
  await shot('soon');
  await tapAt(cx, cy);
  await settle();
  check((await status()).startsWith('You have it'), `${at}: a touch keeps it`);
  await hand(on.base);
  await go.click();
  await page.locator('[data-has-it="novie"]').waitFor();
  check((await hand(on.base)).includes('060000') && (await note()) === '', `${at}: gives it back`);
  await hand(on.base, 'yours');
  await go.click();
  await page.locator('[data-has-it="mine"]').waitFor();
  await hand(on.base, JSON.stringify({ over: 'idle' }));
  await page.locator('[data-has-it="novie"]').waitFor();
  check((await note()) === '5 minutes without a touch: Novie has it again.', `${at}: says why she has it again`, await note());
  await shot('back');
  await hand(on.base, JSON.stringify({ over: 'diary' }));
  await go.click();
  await page.waitForTimeout(400);
  check((await note()).startsWith('Your Diary was read in Noevia'), `${at}: the Diary lock in words`, await note());
  const end = await place(page);
  check(end.over <= 1 && (await page.locator('.her-screen-note').evaluate((e) => e.getBoundingClientRect().bottom <= innerHeight && e.scrollHeight <= e.clientHeight + 1)), `${at}: the words are on the page, all of them`, end);
  await shot('diary');
}

/** Phones with a notch and a home bar, as [top, right, bottom, left], and how round their glass is. The browser itself has no notch, so it is told of one. */
const PHONES = [
  { name: 'browser-upright', width: 393, height: 660, edge: [0, 0, 34, 0], round: 0 }, // the browser's own bars lie over the phone's corners
  { name: 'app-upright', width: 393, height: 852, edge: [59, 0, 34, 0], round: 55 },
  { name: 'on-its-side', width: 852, height: 393, edge: [0, 59, 21, 59], round: 55 },
  { name: 'small-on-its-side', width: 740, height: 360, edge: [0, 0, 24, 32], round: 40 },
  { name: 'small-other-side', width: 740, height: 360, edge: [0, 32, 24, 0], round: 40 },
];
const CORNERS = [[240, 60, 60], [60, 200, 90], [70, 120, 250], [250, 190, 40]]; // as novie-screen-stub.cjs draws them

/** What fingers do on two phones, upright and on their side, with a keyboard of 336 or 220 points that only covers the page, as an iPhone's does. */
async function touches(browser) {
  await Promise.all([PHONES[1], PHONES[2]].map(async (phone) => { const on = await stub('live'); try { for (const scheme of ['dark', 'light']) {
    const at = `touch/${phone.name}/${scheme}`;
    const ctx = await browser.newContext({ viewport: { width: phone.width, height: phone.height }, deviceScaleFactor: 3, colorScheme: scheme, isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
    await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
    const page = await ctx.newPage();
    const cdp = await ctx.newCDPSession(page);
    const [top, right, bottom, left] = phone.edge;
    await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets: { top, right, bottom, left } });
    const shot = (name) => page.screenshot({ path: path.join(OUT, `touch-${phone.name}-${scheme}-${name}.png`) });
    const settle = (ms = 250) => page.waitForTimeout(ms);
    const send = (type, ...points) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
    const pinch = async (x, y, from, to) => { await send('touchStart', [x - from, y]); await send('touchStart', [x - from, y], [x + from, y]); for (let i = 1; i <= 10; i += 1) { const r = from + ((to - from) * i) / 10; await send('touchMove', [x - r, y], [x + r, y]); await page.waitForTimeout(16); } await send('touchEnd'); await settle(); };
    const heard = async () => (await hand(on.base)).filter((m) => m.startsWith('02')).map(pointer);
    const keyboard = (high) => page.evaluate((h) => { if (h) Object.defineProperty(visualViewport, 'height', { configurable: true, get: () => innerHeight - h }); else delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize')); }, high);
    /** Taps a place on her screen where it is seen now, and says where it landed. */
    const tapHers = async (x, y) => { const c = (await place(page)).canvas; await heard(); const spot = [c.x + ((x + 0.5) * c.w) / 1280, c.y + ((y + 0.5) * c.h) / 800]; await page.touchscreen.tap(...spot); await settle(120); return { spot, got: await heard() }; };
    const lands = (r, x, y, slack) => r.got.some((m) => m.buttons === 1) && r.got.every((m) => Math.abs(m.x - x) <= slack && Math.abs(m.y - y) <= slack);
    const buttons = () => page.locator('.her-screen button:visible').evaluateAll((all) => all.map((e) => { const b = e.getBoundingClientRect(); return { what: e.textContent.trim(), x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom, hit: e.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)) }; }));
    const reachable = (all, h) => all.every((b) => b.hit && b.h >= 44 && b.w >= 44 && b.x >= left - 0.5 && b.right <= phone.width - right + 0.5 && b.y >= top - 0.5 && b.bottom <= h + 0.5);

    await page.goto(`${on.base}/`);
    await signIn(page);
    await page.goto(`${on.base}/${ADDRESS}`);
    await live(page);
    await settle(400);
    const first = await place(page);
    const [mx, my] = [first.room.x + first.room.w / 2, first.room.y + first.room.h / 2];
    await shot('1-watching');
    await pinch(mx, my, 30, 110);
    const closer = await place(page);
    check(closer.canvas.w > first.canvas.w * 2 && closer.frame.h > first.room.h - 2 && closer.over <= 1, `${at}: watching, a pinch makes the picture larger, into all the room`, closer);
    check((await page.evaluate(() => visualViewport.scale)) === 1, `${at}: and the page stays as it is`);
    await shot('2-watching-near');
    await pinch(mx, my, 110, 20);
    check(Math.abs((await place(page)).canvas.w - first.canvas.w) < 2, `${at}: and all of it again`);

    await hand(on.base, 'yours');
    await page.locator('.her-screen-go').click();
    await page.locator('[data-has-it="mine"]').waitFor();
    await settle();
    await shot('3-mine');
    check((await page.locator('.her-screen-note').innerText()).startsWith('Pinch to zoom'), `${at}: one line about the fingers, the first time`);
    check(lands(await tapHers(960, 200), 960, 200, 2), `${at}: a tap lands where it is put`);
    await heard();
    await pinch(mx, my, 30, 110);
    check((await heard()).length === 0, `${at}: a pinch sends nothing`);
    const p = await place(page);
    const spot = [Math.floor(((mx - p.canvas.x) / p.canvas.w) * 1280), Math.floor(((my - p.canvas.y) / p.canvas.h) * 800)];
    check(lands(await tapHers(...spot), ...spot, 1), `${at}: nearer, a tap lands to the point`);
    await send('touchStart', [mx, my]);
    await settle(600);
    check(await page.locator('.her-screen-mark[data-what="held"]').count() === 1 && (await heard()).length === 0, `${at}: a held finger is marked, nothing goes out yet`);
    await shot('4-held');
    await send('touchEnd');
    await settle();
    check((await heard()).some((m) => m.buttons === 4), `${at}: and it is the right button`);

    const all = phone.width > phone.height ? 220 : 336;
    for (const full of [false, true]) {
      const where = full ? 'the whole phone' : 'the page';
      if (full) { await page.getByRole('button', { name: 'Full window' }).click(); await settle(400); await shot('6-full-near'); await pinch(mx, my, 150, 15); await shot('7-full'); }
      const f = await place(page);
      check(reachable(await buttons(), phone.height - bottom), `${at}: ${where}: every button can be reached`, await buttons());
      if (full) check(f.frame.w >= first.frame.w - 1 && (await page.locator('.tabbar, .slim-menu').evaluateAll((x) => x.every((e) => getComputedStyle(e).visibility === 'hidden'))), `${at}: the whole phone: at least as large, and nothing under it can be reached`, f);
      const low = await place(page);
      // Something low on the screen, which the keyboard will cover.
      const y = Math.min(low.frame.bottom, low.room.bottom) - 12, x = low.frame.x + low.frame.w * 0.7;
      const hers = [Math.floor(((x - low.canvas.x) / low.canvas.w) * 1280), Math.floor(((y - low.canvas.y) / low.canvas.h) * 800)];
      await tapHers(...hers);
      await page.locator('.her-screen-touch').click();
      await keyboard(all);
      await settle(400);
      const k = await place(page);
      const now = [k.canvas.x + (hers[0] / 1280) * k.canvas.w, k.canvas.y + (hers[1] / 800) * k.canvas.h];
      check(k.room.h > 60 && now[1] > k.room.y && now[1] < k.room.bottom && k.room.bottom <= phone.height - all && now[0] > k.room.x && now[0] < k.room.right, `${at}: ${where}: what he touched stays above the keyboard`, { now, k });
      check(reachable(await buttons(), phone.height - all), `${at}: ${where}: so do the buttons`, await buttons());
      await hand(on.base);
      await page.keyboard.insertText('Hello');
      await settle(150);
      const typed = await place(page);
      check(words(await hand(on.base)) === 'Hello' && Math.abs(typed.canvas.x - k.canvas.x) < 1 && Math.abs(typed.canvas.y - k.canvas.y) < 1 && (await page.evaluate(() => scrollY)) === 0, `${at}: ${where}: typing arrives and moves nothing`, { k, typed });
      check(lands(await tapHers(...hers), ...hers, 2) && await page.evaluate(() => document.activeElement?.classList.contains('her-screen-keys')), `${at}: ${where}: a tap lands there and the keyboard stays`);
      await page.evaluate(([h, w, c]) => { const e = document.createElement('div'); e.id = 'qa-keys'; e.style.cssText = `position:fixed;left:0;bottom:0;width:${w}px;height:${h}px;background:${c};z-index:9999`; document.body.append(e); }, [all, phone.width, scheme === 'dark' ? '#333' : '#ccc']);
      await shot(full ? '8-full-typing' : '5-typing');
      await page.evaluate(() => document.getElementById('qa-keys').remove());
      await page.locator('.her-screen-touch').click();
      await keyboard(0);
      await settle(400);
    }
    await hand(on.base, JSON.stringify({ soon: 30 }));
    await settle();
    check(/(30|29) s/.test(await page.locator('.her-screen-line').innerText()), `${at}: the whole phone: the warning is there`);
    await shot('9-full-soon');
    await tapHers(300, 300);
    await page.locator('.her-screen-go').click();
    await page.locator('[data-has-it="novie"]').waitFor();
    check(true, `${at}: the whole phone: given back`);
    await shot('10-full-watching');
    await page.getByRole('button', { name: 'Leave full window' }).click();
    await settle();
    check(await page.locator('.her-screen[data-full]').count() === 0, `${at}: and out again`);
    await ctx.close();
  } } finally { on.child.kill(); } }));
}

async function corners(browser) {
  await Promise.all(PHONES.map(async (phone) => { const on = await stub('live'); try {
    for (const scheme of ['dark', 'light']) {
      const ctx = await browser.newContext({ viewport: { width: phone.width, height: phone.height }, deviceScaleFactor: 3, colorScheme: scheme, isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
      await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
      const page = await ctx.newPage();
      const [top, right, bottom, left] = phone.edge;
      await (await ctx.newCDPSession(page)).send('Emulation.setSafeAreaInsetsOverride', { insets: { top, right, bottom, left } });
      await page.goto(`${on.base}/`);
      await signIn(page);
      await page.goto(`${on.base}/${ADDRESS}`);
      await live(page);
      await page.waitForTimeout(400);
      await hand(on.base, 'yours');
      for (const state of ['watching', 'mine']) {
        const at = `corners/${phone.name}/${scheme}/${state}`;
        if (state === 'mine') { await page.locator('.her-screen-go').click(); await page.locator('[data-has-it="mine"]').waitFor(); await page.waitForTimeout(400); }
        const p = await place(page);
        const f = p.frame;
        const png = await page.screenshot({ path: path.join(OUT, `corners-${phone.name}-${scheme}-${state}.png`) });
        const glass = await ctx.newPage();
        // One point in from each corner, on the glass itself.
        const seen = await glass.evaluate(async ([b64, spots]) => { const img = new Image(); img.src = `data:image/png;base64,${b64}`; await img.decode(); const c = document.createElement('canvas'); c.width = img.width; c.height = img.height; const g = c.getContext('2d'); g.drawImage(img, 0, 0); return spots.map(([x, y]) => [...g.getImageData(Math.round(x * 3), Math.round(y * 3), 1, 1).data].slice(0, 3)); },
          [png.toString('base64'), [[f.x + 1.5, f.y + 1.5], [f.right - 1.5, f.y + 1.5], [f.x + 1.5, f.bottom - 1.5], [f.right - 1.5, f.bottom - 1.5]]]);
        await glass.close();
        check(seen.every((c, i) => c.every((v, j) => Math.abs(v - CORNERS[i][j]) < 25)), `${at}: all four corners of her picture are there`, seen);
        // How far a corner of the picture lies outside the round corner of the phone; 0 or less is on the glass.
        const r = phone.round;
        const cut = [[f.x, f.y], [f.right, f.y], [f.x, f.bottom], [f.right, f.bottom]].map(([x, y]) => { const dx = Math.max(r - x, x - (p.w - r), 0), dy = Math.max(r - y, y - (p.h - r), 0); return dx && dy ? Math.round(Math.hypot(dx, dy) - r) : 0; });
        check(cut.every((c) => c <= 0), `${at}: the phone's round corners cut nothing off it`, { cut, f });
        const things = await page.locator('.her-screen-frame, .her-screen-head button:visible, .her-screen-line, .her-screen-act button:visible, .her-screen-before:visible').evaluateAll((all) => all.map((e) => { const b = e.getBoundingClientRect(); return { what: e.className.toString().slice(0, 40), x: b.x, y: b.y, right: b.right, bottom: b.bottom }; }));
        const hidden = things.filter((b) => b.y < top - 0.5 || b.x < left - 0.5 || b.right > p.w - right + 0.5 || b.bottom > p.h - bottom + 0.5);
        check(things.length >= 4 && hidden.length === 0, `${at}: nothing under the notch or the home bar`, hidden);
        check(p.over <= 1 && Math.abs(f.w / f.h - 1.6) < 0.03, `${at}: keeps its shape, nothing sideways`, p);
      }
      await ctx.close();
    }
  } finally { on.child.kill(); } }));
}

/** The longest words there are: everything can still be reached and read, with the keyboard, the warning and the whole phone. */
async function languages(browser) {
  await Promise.all([PHONES[1], PHONES[2]].map(async (phone) => { const on = await stub('live'); try {
    // Signed in once, in English: the words on that page are found by name.
    const door = await browser.newContext();
    const way = await door.newPage();
    await way.goto(`${on.base}/`);
    await signIn(way);
    await way.locator('.slim-menu').waitFor();
    const storageState = await door.storageState();
    await door.close();
    for (const lang of ['de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const at = `words/${phone.name}/${lang}`;
    const ctx = await browser.newContext({ viewport: { width: phone.width, height: phone.height }, colorScheme: 'dark', locale: lang, storageState, isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
    const page = await ctx.newPage();
    const [top, right, bottom, left] = phone.edge;
    await (await ctx.newCDPSession(page)).send('Emulation.setSafeAreaInsetsOverride', { insets: { top, right, bottom, left } });
    await page.goto(`${on.base}/${ADDRESS}`);
    await live(page);
    await hand(on.base, 'yours');
    check((await page.evaluate(() => document.documentElement.lang)).slice(0, 2) === lang.slice(0, 2), `${at}: in that language`);
    const high = phone.width > phone.height ? 220 : 336;
    const fits = async (what, low) => {
      await page.waitForTimeout(250);
      const bad = await page.locator('.her-screen button:visible, .her-screen-line, .her-screen-before:visible, .her-screen-note').evaluateAll((all, [t, rr, b, l]) => all.map((e) => { const x = e.getBoundingClientRect(); return { what: e.className.toString().slice(0, 24) + e.textContent.slice(0, 40), y: x.y, bottom: x.bottom, over: [e.scrollWidth - e.clientWidth, e.scrollHeight - e.clientHeight], out: x.width > 1 && x.height > 1 && (x.y < t - 0.5 || x.bottom > b + 0.5 || x.x < l - 0.5 || x.right > rr + 0.5) }; }).filter((x) => x.out || (!/her-screen-line/.test(x.what) && (x.over[0] > 1 || x.over[1] > 1))), [top, phone.width - right, low, left]);
      check(bad.length === 0, `${at}: ${what}`, bad);
    };
    await fits('watching', phone.height - bottom);
    await page.locator('.her-screen-go').click();
    await page.locator('[data-has-it="mine"]').waitFor();
    await fits('his', phone.height - bottom);
    for (const full of [false, true]) {
      if (full) { await page.locator('.her-screen-zoom').click(); await hand(on.base, JSON.stringify({ soon: 30 })); await fits('the whole phone, the warning', phone.height - bottom); if (lang === 'de-DE') await page.screenshot({ path: path.join(OUT, `words-${phone.name}-full.png`) }); }
      await page.locator('.her-screen-touch').click();
      const vv = (h) => page.evaluate((x) => { if (x) Object.defineProperty(visualViewport, 'height', { configurable: true, get: () => innerHeight - x }); else delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize')); }, h);
      await vv(high);
      await fits(`${full ? 'the whole phone' : 'the page'}, typing`, phone.height - high);
      if (lang === 'de-DE') await page.screenshot({ path: path.join(OUT, `words-${phone.name}-typing-${full}.png`) });
      await vv(0);
      await page.locator('.her-screen-touch').click();
    }
    await ctx.close();
  } } finally { on.child.kill(); } }));
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  const off = await stub('');
  try {
    await Promise.all([corners(browser), touches(browser), languages(browser)]);
    if (process.env.QA_ONLY === 'corners') return;
    // Every size has its own server, so they can go side by side.
    await Promise.all(SIZES.map(async (size) => { const on = await stub('live'); try { for (const scheme of ['dark', 'light']) {
      const at = `${size.name}/${scheme}`;
      const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, colorScheme: scheme, isMobile: !!size.phone, hasTouch: !!(size.phone || size.touch), reducedMotion: 'reduce' });
      await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
      const page = await ctx.newPage();
      const wrong = [];
      page.on('pageerror', (e) => wrong.push(String(e)));
      page.on('console', (m) => { if (m.type() === 'error' && !/^Failed to load resource|^Failed when connecting: Connection closed \(code: 400\d\)/.test(m.text())) wrong.push(m.text()); /* the stub has no answer for some addresses; noVNC says it when it is turned away */ });
      page.on('request', (r) => { if (!r.url().startsWith(on.base) && !/^(data|blob):/.test(r.url())) wrong.push(`elsewhere: ${r.url()}`); });
      const shot = (name) => page.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-${name}.png`) });
      await say(on.base, 'live');
      await page.goto(`${on.base}/`);
      await signIn(page);
      if (size.phone) {
        await page.goto(`${on.base}/#/agents`);
        await page.locator('[data-menu-button]').first().click();
        const tile = page.locator('[data-phone-menu="agents"]').getByRole('button', { name: "Novie's computer" });
        await tile.waitFor();
        await page.waitForTimeout(700);
        const box = await tile.boundingBox();
        check(box.height >= 44 && box.width >= 44, `${at}: her computer is a row of the Agents menu, big enough`, box);
        await shot('menu');
        await tile.click();
      } else {
        await page.goto(`${on.base}/#/agents`);
        const row = page.getByRole('button', { name: "Novie's computer" });
        await row.waitFor({ timeout: 4000 }).catch(() => {});
        if (!(await row.isVisible().catch(() => false))) await page.locator('.slim-item', { hasText: 'Agents' }).first().click();
        await row.waitFor();
        await page.waitForTimeout(700);
        await shot('menu');
        await row.click();
      }
      await live(page);
      check(page.url().endsWith(ADDRESS), `${at}: found by hand`, page.url());
      await page.waitForTimeout(400);
      const a = await look(page);
      await page.waitForTimeout(500);
      const b = await look(page);
      check(a && a.width === 1280 && a.height === 800 && a.colours > 12, `${at}: a picture in colour`, a && { ...a, all: undefined });
      check(a && b && a.all !== b.all, `${at}: it moves`);
      const p = await place(page);
      check(p.over <= 1 && p.frame.right <= p.w + 1 && p.frame.bottom <= p.h + 1 && p.frame.x >= 0, `${at}: all of it is on the page`, p);
      check(Math.abs(p.frame.w / p.frame.h - 1.6) < 0.03 && p.canvas.w > p.frame.w * 0.97 && p.canvas.h > p.frame.h * 0.97, `${at}: its own shape, filled`, p);
      check(Math.max(p.frame.w / p.room.w, p.frame.h / p.room.h) > 0.98, `${at}: as large as there is room`, p);
      check((await page.locator('[role=status]').filter({ hasText: "Live. You're watching." }).count()) === 1, `${at}: says it is live`);
      check(!/Give back|Keyboard|Paste|Restart/.test(await page.locator('[data-novie-computer]').innerText()), `${at}: offers watching, and to take over`);
      check(!size.phone || (p.zoom?.h >= 44 && p.zoom.w >= 44), `${at}: the button is big enough`, p.zoom);
      await shot('live');

      const sizes = [];
      page.on('websocket', () => {});
      const cdp = await ctx.newCDPSession(page);
      await cdp.send('Network.enable');
      cdp.on('Network.webSocketFrameSent', (e) => sizes.push(Buffer.from(e.response.payloadData, 'base64')));
      await page.mouse.click(p.frame.x + p.frame.w / 2, p.frame.y + p.frame.h / 2);
      await page.waitForTimeout(80);
      check((await page.locator('.her-screen-tip').innerText()) === "You're only watching", `${at}: a tap says it only watches`);
      await shot('tap');
      await page.keyboard.type('secret');
      await page.mouse.wheel(0, 200);
      await page.waitForTimeout(500);
      check(sizes.length > 0 && sizes.every((m) => m[0] === 3 && m.length === 10), `${at}: taps, keys and the wheel send nothing`, sizes.filter((m) => m[0] !== 3).map((m) => [...m]));

      if (size.phone) {
        // A finger drawn to the right over her screen is meant for her screen; the same on the page's head brings the menu in.
        // Each touch carries the time a finger would have had it: on a busy machine the pauses between them say nothing about how fast he drew.
        const draw = async (x, y) => {
          const from = Date.now() / 1000;
          await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', timestamp: from, touchPoints: [{ x, y, id: 1 }] });
          for (let i = 1; i <= 12; i++) { await page.waitForTimeout(16); await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', timestamp: from + i * 0.016, touchPoints: [{ x: x + i * 14, y, id: 1 }] }); }
          await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', timestamp: from + 13 * 0.016, touchPoints: [] });
          await page.waitForTimeout(700);
          return page.evaluate(() => { const m = document.querySelector('[data-phone-menu]'); return !!m && !m.inert; });
        };
        check(!(await draw(p.frame.x + 60, p.frame.y + p.frame.h / 2)), `${at}: a finger drawn over her screen leaves the menu away`);
        const head = await page.locator('.her-screen-head h1').boundingBox();
        check(await draw(head.x + 10, head.y + head.height / 2), `${at}: on the page's head it brings the menu in`);
        await page.keyboard.press('Escape');
        await page.waitForTimeout(700);
      }
      const mouse = !size.phone && !size.touch;
      check(!!p.zoom === (!mouse || p.frame.w < 1280 * 0.95), `${at}: "Zoom in" is there when it would do something, "Full window" for fingers`, p);
      if (p.zoom && mouse) {
      await page.locator('.her-screen-zoom').click();
      await page.waitForTimeout(300);
      const near = await page.evaluate(() => { const s = document.querySelector('.her-screen-scroll'); s.scrollTo(200, 150); const c = s.querySelector('canvas').getBoundingClientRect(); return { left: s.scrollLeft, top: s.scrollTop, w: Math.round(c.width), room: [s.clientWidth, s.clientHeight], over: document.documentElement.scrollWidth - innerWidth }; });
      check(near.w === 1280 && near.over <= 1 && (near.room[0] >= 1280 || near.left > 0) && (near.room[1] >= 800 || near.top > 0), `${at}: nearer, and it can be moved about`, near);
      await shot('near');
      await page.locator('.her-screen-zoom').click();
      }

      await takeOver(page, ctx, on, size, at, shot);

      for (const [code, words] of [['4001', "Her computer isn't answering"], ['4002', "Her computer didn't let Noevia in"], ['4004', 'Already open in three places']]) {
        await say(on.base, code);
        await page.locator('.her-screen-off b', { hasText: words }).waitFor({ timeout: 20000 });
        if (code === '4001') { check(/^Not reachable since \d/.test(await page.locator('[data-novie-computer] [role=status]').innerText()), `${at}: since when`); await page.waitForTimeout(400); await shot('silent');
          // What is really on the glass, not what the page thinks: the pale last picture around the words has many colours, an empty frame has one.
          const clip = await page.locator('.her-screen-frame').boundingBox();
          const png = (await page.screenshot({ clip: { x: clip.x, y: clip.y, width: clip.width, height: clip.height } })).toString('base64');
          const glass = await ctx.newPage();
          const tones = await glass.evaluate(async (b64) => { const img = new Image(); img.src = `data:image/png;base64,${b64}`; await img.decode(); const c = document.createElement('canvas'); c.width = img.width; c.height = img.height; const g = c.getContext('2d'); g.drawImage(img, 0, 0); const d = g.getImageData(0, Math.floor(img.height * 0.08), img.width, Math.floor(img.height * 0.15)).data; const seen = new Set(); for (let i = 0; i < d.length; i += 4) seen.add(`${d[i] >> 2},${d[i + 1] >> 2},${d[i + 2] >> 2}`); return seen.size; }, png);
          await glass.close();
          check(tones > 8, `${at}: the last picture can be seen under the words`, tones); }
        // A break keeps the last picture under the words; somebody who isn't let in sees nothing of it.
        const kept = await page.evaluate(() => { const c = document.querySelector('.her-screen-picture canvas[data-still]'); if (!c) return 0; const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; const seen = new Set(); for (let i = 0; i < d.length; i += 4004) seen.add(`${d[i]},${d[i + 1]},${d[i + 2]}`); return seen.size; });
        check(code === '4001' ? kept > 12 : kept === 0, `${at}: ${code}: ${code === '4001' ? 'the last picture stays' : 'no old picture'}`, kept);
        check(true, `${at}: ${words}`);
      }
      await say(on.base, 'live');
      await live(page).catch(() => {});
      check(await page.locator('[data-novie-computer="live"]').count() === 1, `${at}: comes back by itself`);
      await page.locator('.her-screen-picture canvas[data-still]').waitFor({ state: 'detached', timeout: 5000 });
      const back = await look(page);
      check(back && back.colours > 12, `${at}: a moving picture again, nothing lies over it`, back && back.colours);
      // The app is left and opened again, as a phone does it: the picture stays, and it goes on by itself.
      const turn = (to) => page.evaluate((v) => { Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => v }); document.dispatchEvent(new Event('visibilitychange')); }, to);
      await turn('hidden');
      await page.waitForTimeout(300);
      check(await page.locator('[data-novie-computer="connecting"] canvas[data-still]').count() === 1, `${at}: left: the last picture, and it doesn't say live`);
      await turn('visible');
      await live(page);
      check(await page.locator('.her-screen-picture canvas:not([data-still])').count() === 1, `${at}: back: live again`);
      check(wrong.length === 0, `${at}: no errors, nothing asked elsewhere`, wrong.slice(0, 4));
      await ctx.close();
    } } finally { on.child.kill(); } }));
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 720 } });
    const page = await ctx.newPage();
    await page.goto(`${off.base}/`);
    await signIn(page);
    await page.goto(`${off.base}/#/agents`);
    await page.waitForTimeout(1500);
    check(!(await page.locator('body').innerText()).includes("Novie's computer"), 'not offered: no row');
    await page.goto(`${off.base}/${ADDRESS}`);
    await page.waitForTimeout(1500);
    check(await page.locator('[data-novie-computer]').count() === 0, 'not offered: no page');
  } finally {
    await browser.close();
    off.child.kill();
  }
})().then(() => {
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
}).catch((e) => { console.error(e); process.exit(2); });
