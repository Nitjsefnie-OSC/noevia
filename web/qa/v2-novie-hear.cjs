#!/usr/bin/env node
// Browser check and screenshots of speaking into Novie's box (switch `novieHears`), on the stub server's made-up door and made-up listening service, with
// Chrome's made-up microphone (a beep a second) and under the app's own headers (rs/bins/noevia-server/src/reply.rs).
// - the microphone in the empty box; listening with the seconds; the words in the box, where he can change them; nothing sent by itself
// - what arrives is plain 16 kHz sound with something in it; the browser says the microphone is shut afterwards, after Cancel and when the page is left
// - a service that says no; a page without leave for the microphone, a reload, and it works; no switch, no microphone
// - no request elsewhere, nothing blocked by the page's rules, no word in the browser's stores
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(__dirname, '..', '..', 'reports', 'novie-hear'));
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core');
const SIZES = [
  { name: '1280x720', width: 1280, height: 720 }, { name: '1440x900', width: 1440, height: 900 }, { name: '390x844', width: 390, height: 844, phone: true },
  { name: '568x320', width: 568, height: 320, phone: true }, { name: '820x1180', width: 820, height: 1180, touch: true },
];
const LANGUAGES = ['de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
const WORDS = 'Novie, water the lemon tree.';
let failed = 0, passed = 0;
const check = (ok, what, seen) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${what}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };

async function stub(hears) {
  const port = takePort();
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'novies-place', QA_NOVIE_TAB: '1', QA_NOVIE_HEAR: hears ? '1' : '' }, stdio: 'ignore' });
  const base = `http://localhost:${port}`;
  for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 100)); }
  throw new Error('stub server did not start');
}
const door = async (base, set) => (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set }) })).json();


/** His passkey in this browser, or none. */
async function passkey(ctx, page, base) {
  const { key } = await door(base);
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 } });
}


/** Counts the microphones this page has open. */
const watchMicrophones = () => {
  window.__open = [];
  if (!navigator.mediaDevices) return; // about:blank
  const ask = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
  // `__hold` keeps one step from ending until `__go()`: the question to him, the sound file, or the start of the audio thread.
  let go = null;
  const held = (what) => (window.__hold === what ? new Promise((r) => { go = r; window.__held = what; }) : null);
  window.__go = () => { window.__hold = null; go?.(); go = null; };
  navigator.mediaDevices.getUserMedia = async (c) => { await held('asking'); const s = await ask(c); window.__open.push(...s.getTracks()); return s; };
  const add = AudioWorklet.prototype.addModule, resume = AudioContext.prototype.resume;
  AudioWorklet.prototype.addModule = async function addModule(...a) { await held('module'); return add.apply(this, a); };
  AudioContext.prototype.resume = async function start() { await held('resume'); return resume.apply(this); };
  document.addEventListener('securitypolicyviolation', (e) => { (window.__blocked ??= []).push(e.violatedDirective); });
};
const live = (page) => page.evaluate(() => window.__open.filter((t) => t.readyState === 'live').length);

async function openChat(browser, base, size, scheme, locale = 'en-GB', preset = null) {
  const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, colorScheme: scheme, locale, isMobile: !!size.phone, hasTouch: !!(size.phone || size.touch), reducedMotion: 'reduce' });
  await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
  if (preset) await ctx.addInitScript((p) => { try { localStorage.setItem('noevia.v2.appearance', JSON.stringify({ preset: p })); } catch { /* none */ } }, preset);
  // This script presses the unlock button; what the page asks by itself has a script of its own (v2-novie-home.cjs).
  await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; });
  await ctx.addInitScript(watchMicrophones);
  const page = await ctx.newPage(), wrong = [];
  page.on('pageerror', (e) => wrong.push(String(e)));
  page.on('console', (m) => { if (m.type() === 'error' && !/^Failed to load resource/.test(m.text())) wrong.push(m.text()); });
  page.on('request', (r) => { if (!r.url().startsWith(base) && !/^(data|blob):/.test(r.url())) wrong.push(`elsewhere: ${r.url()}`); });
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  await page.goto(`${base}/#/agents`);
  await page.locator('[data-novie-tab="locked"]').waitFor({ timeout: 30000 });
  await passkey(ctx, page, base);
  await page.locator('[data-novie-unlock]').click();
  await page.locator('[data-novie-hello], [data-novie-said]').first().waitFor({ timeout: 15000 });
  return { ctx, page, wrong };
}
const speak = '[data-novie-speak]';

async function walk(browser, size, scheme) {
  const at = `${size.name}/${scheme}`;
  const { child, base } = await stub(true);
  let ctx;
  try {
    const opened = await openChat(browser, base, size, scheme);
    ctx = opened.ctx;
    const { page, wrong } = opened;
    const shot = (name) => page.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-${name}.png`) });
    const press = (sel) => (size.phone || size.touch ? page.locator(sel).tap() : page.locator(sel).click());
    const fits = async (what) => {
      const l = await page.evaluate(() => {
        const all = [...document.querySelectorAll('.nt-box button, .nt-box textarea, .nt-hear, .nt-note')].filter((b) => b.getClientRects().length).map((b) => ({ r: b.getBoundingClientRect(), button: b.tagName === 'BUTTON', name: b.getAttribute('aria-label') || b.textContent.trim() }));
        return { over: document.documentElement.scrollWidth - innerWidth, out: all.filter((b) => b.r.left < -1 || b.r.right > innerWidth + 1 || b.r.bottom > innerHeight + 1).length, small: all.filter((b) => b.button && (b.r.height < 44 || b.r.width < 44)).map((b) => b.name), unnamed: all.filter((b) => b.button && !b.name).length };
      });
      check(l.over <= 1 && l.out === 0 && l.unnamed === 0, `${at}: ${what}: all of it is in view and has a name`, l);
      if (size.phone || size.touch) check(l.small.length === 0, `${at}: ${what}: big enough for a thumb`, l.small);
    };
    const box = page.locator('[data-novie-box]');

    check(await page.locator(speak).getAttribute('aria-label') === 'Speak instead of typing' && await page.evaluate(() => window.__open.length) === 0, `${at}: a microphone in the empty box, and nothing listens yet`);
    await fits('empty');
    await shot('1-empty');
    await press(speak);
    await page.locator('[data-novie-hears="listening"]').waitFor();
    await page.waitForTimeout(2300);
    check(await live(page) === 1 && /Listening.*0:02 of 2:00/s.test(await page.locator('.nt-hear').innerText()), `${at}: it listens and says so`, await page.locator('.nt-hear').innerText());
    await fits('listening');
    await shot('2-listening');
    await press(speak);
    await page.getByText('Writing it down…').first().waitFor();
    check(await live(page) === 0, `${at}: the second press shuts the microphone at once`);
    await shot('3-writing');
    // Looked at from here: the page's rules let nobody run a text as a script, not even this check.
    for (let i = 0; i < 80 && await box.inputValue() !== WORDS; i += 1) await page.waitForTimeout(100);
    check(await box.inputValue() === WORDS, `${at}: his words are in the box`, await box.inputValue());
    check(await page.locator('[data-novie-send]').isEnabled() && await page.locator('[data-novie-said]').count() === 0, `${at}: the words are in the box; he sends them himself`);
    await fits('words');
    await shot('4-words');
    const [sound] = (await door(base)).sounds;
    check(sound.type === 'application/octet-stream' && sound.bytes % 2 === 0 && sound.bytes > 2 * 32000 && sound.bytes < 4 * 32000 && sound.loudest > 300, `${at}: plain sound of the right length with something in it`, sound);

    await box.fill('');
    await press(speak);
    await page.locator('[data-novie-hears="listening"]').waitFor();
    await press('[data-novie-hear-cancel]');
    await page.waitForTimeout(400);
    check(await live(page) === 0 && await box.inputValue() === '' && (await door(base)).sounds.length === 1, `${at}: Cancel shuts it, and nothing is sent`);

    await door(base, { ear: 'no_room' });
    await press(speak);
    await page.waitForTimeout(700);
    await press(speak);
    await page.locator('[data-novie-hear-why="no_room"]').waitFor();
    await fits('no room');
    await shot('5-no-room');
    await door(base, { ear: 'ok' });

    // Another page, while it listens.
    await press(speak);
    await page.locator('[data-novie-hears="listening"]').waitFor();
    await page.evaluate(() => { window.location.hash = '#/chat'; });
    await page.waitForTimeout(500);
    check(await live(page) === 0, `${at}: leaving the page shuts the microphone`);

    // Loaded without leave for the microphone, as when he signs in on a page that was already there.
    await door(base, { closed: true });
    await page.goto('about:blank');
    await page.goto(`${base}/#/agents`);
    await page.locator(speak).waitFor({ timeout: 15000 });
    await press(speak);
    await page.locator('[data-novie-hear-why="reload"]').waitFor();
    await page.waitForTimeout(300); // the button is back from being pressed
    await fits('reload');
    await shot('6-reload');
    await door(base, { closed: false });
    await press('.nt-reload');
    await page.waitForTimeout(1200);
    await page.locator(speak).waitFor({ timeout: 15000 });
    await press(speak);
    await page.locator('[data-novie-hears="listening"]').waitFor({ timeout: 5000 });
    const open = await live(page);
    check(open === 1, `${at}: after the reload it listens`, open);
    await press('[data-novie-hear-cancel]');

    const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
    check(!stored.includes('lemon'), `${at}: no word in the browser's stores`);
    check(await page.evaluate(() => !window.__blocked), `${at}: nothing was blocked by the page's rules`, await page.evaluate(() => window.__blocked));
    check(wrong.length === 0, `${at}: no error and no request elsewhere`, wrong.slice(0, 4));
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await ctx?.pages()[0]?.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-broken.png`) }).catch(() => {}); } finally { await ctx?.close(); child.kill(); }
}

/** The longest words on the smallest phone. */
async function languages(browser) {
  const { child, base } = await stub(true);
  try {
    for (const locale of LANGUAGES) {
      const { ctx, page } = await openChat(browser, base, { width: 320, height: 568, phone: true }, 'light', locale);
      const over = () => page.evaluate(() => [...document.querySelectorAll('.nt-box *')].filter((b) => b.getClientRects().length && b.getBoundingClientRect().right > innerWidth + 1).length);
      await page.locator(speak).tap();
      await page.locator('[data-novie-hears="listening"]').waitFor();
      const out = await over();
      const high = await page.evaluate(() => Math.max(...[...document.querySelectorAll('.nt-hear > span')].map((e) => e.getBoundingClientRect().height)));
      await page.screenshot({ path: path.join(OUT, `320x568-${locale}-listening.png`) });
      await door(base, { ear: 'no_room' });
      await page.waitForTimeout(500);
      await page.locator(speak).tap();
      const note = page.locator('[data-novie-hear-why="no_room"]');
      await note.waitFor();
      check(high < 30 && out === 0 && await over() === 0 && !/wasn’t kept/.test(await note.innerText()), `${locale}: its own words, and they fit at 320, the listening line in one row`, { high, out });
      await page.screenshot({ path: path.join(OUT, `320x568-${locale}-no-room.png`) });
      await door(base, { ear: 'ok' });
      await ctx.close();
    }
  } catch (e) { check(false, `languages: ${String(e).split('\n')[0]}`); } finally { child.kill(); }
}

/** In German, in coloured themes, on two phones: the three states, and whether the sign on the button can be seen. */
async function themed(browser) {
  const { child, base } = await stub(true);
  try {
    for (const [w, h] of [[390, 844], [320, 568]]) for (const preset of ['terracotta', 'burgundy']) for (const scheme of ['dark', 'light']) {
      const at = `${preset}/${w}/${scheme}`;
      const { ctx, page, wrong } = await openChat(browser, base, { width: w, height: h, phone: true }, scheme, 'de-DE', preset);
      const look = async (state) => {
        const l = await page.evaluate(() => {
          const c = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
          const rgb = (...layers) => { c.fillStyle = '#fff'; c.fillRect(0, 0, 1, 1); for (const x of layers) { c.fillStyle = x; c.fillRect(0, 0, 1, 1); } return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3); };
          const light = (p) => { const [r, g, b] = p.map((v) => { const x = v / 255; return x <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
          const under = (el) => { const all = []; for (let e = el; e; e = e.parentElement) all.unshift(getComputedStyle(e).backgroundColor); return all; };
          const between = (el) => { const back = under(el), a = light(rgb(...back)), b = light(rgb(...back, getComputedStyle(el).color)); return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05); };
          const line = document.querySelector('.nt-hear > span'), button = document.querySelector('[data-novie-speak]');
          return { sign: between(button), line: line ? between(line) : 21, out: [...document.querySelectorAll('.nt-box *')].filter((b) => b.getClientRects().length && (b.getBoundingClientRect().right > innerWidth + 1 || b.getBoundingClientRect().bottom > innerHeight + 1)).length, side: document.documentElement.scrollWidth - innerWidth };
        });
        // The button is off while it writes, and says so by its colour.
        check((state === 'writing' || l.sign >= 3) && l.line >= 4.5 && l.out === 0 && l.side <= 0, `${at}: ${state}: to be seen, and all of it in view`, l);
        await page.screenshot({ path: path.join(OUT, `theme-${preset}-${w}-${scheme}-${state}.png`) });
      };
      await look('empty');
      await page.locator(speak).tap();
      await page.locator('[data-novie-hears="listening"]').waitFor();
      await page.waitForTimeout(1200);
      await look('listening');
      await page.locator(speak).tap();
      await page.getByText('Wird aufgeschrieben').first().waitFor();
      await look('writing');
      await page.locator('[data-novie-send]').waitFor({ timeout: 8000 });
      await page.screenshot({ path: path.join(OUT, `theme-${preset}-${w}-${scheme}-words.png`) });
      check(wrong.length === 0, `${at}: no error`, wrong.slice(0, 3));
      await ctx.close();
    }
  } catch (e) { check(false, `themes: ${String(e).split('\n')[0]}`); } finally { child.kill(); }
}

/** In every step on the way, every way out: no microphone may be open while the page says "off", and none may open afterwards. */
async function shutting(browser) {
  const { child, base } = await stub(true);
  try {
    const { ctx, page, wrong } = await openChat(browser, base, { width: 390, height: 844, phone: true }, 'dark');
    const at = () => page.evaluate(() => document.querySelector('[data-novie-hears]')?.dataset.novieHears ?? 'gone');
    const seen = (v) => page.evaluate((x) => { Object.defineProperty(document, 'visibilityState', { value: x, configurable: true }); document.dispatchEvent(new Event('visibilitychange')); }, v);
    const OUT_BY = {
      Cancel: () => page.locator('[data-novie-hear-cancel]').tap(),
      'a hidden page': () => seen('hidden'),
      'another page of Noevia': () => page.evaluate(() => { window.location.hash = '#/chat'; }),
      Escape: () => page.locator('[data-novie-box]').press('Escape'),
    };
    for (const step of ['asking', 'module', 'resume', 'listening', 'writing']) for (const [how, leave] of Object.entries(OUT_BY)) {
      const name = `${step}, then ${how}`;
      await page.evaluate((s) => { window.__open = []; window.__held = null; window.__hold = ['asking', 'module', 'resume'].includes(s) ? s : null; }, step);
      await page.locator(speak).tap();
      if (['asking', 'module', 'resume'].includes(step)) {
        for (let i = 0; i < 50 && await page.evaluate(() => window.__held) !== step; i += 1) await page.waitForTimeout(40);
        check(await at() === 'asking' && await page.locator('[data-novie-hear-cancel]').isVisible() && await live(page) === (step === 'asking' ? 0 : 1), `${name}: the step is reached, and Cancel is there`, [await at(), await live(page)]);
      } else {
        await page.locator('[data-novie-hears="listening"]').waitFor();
        await page.waitForTimeout(450);
        if (step === 'writing') { await page.locator(speak).tap(); await page.locator('[data-novie-hears="writing"]').waitFor(); }
      }
      await leave();
      await page.waitForTimeout(60);
      const now = await live(page);
      await page.evaluate(() => window.__go()); // the late yes, the file after all
      await page.waitForTimeout(350);
      check(now === 0 && await live(page) === 0, `${name}: shut at once, and nothing opens afterwards`, [now, await live(page)]);
      if (how === 'a hidden page') await seen('visible');
      if (how === 'another page of Noevia') await page.evaluate(() => { window.location.hash = '#/agents'; });
      // Hidden while it listened or wrote: his words come into the box all the same.
      if (how === 'a hidden page' && ['listening', 'writing'].includes(step)) for (let i = 0; i < 40 && !(await page.locator('[data-novie-box]').inputValue()); i += 1) await page.waitForTimeout(50);
      await page.locator('[data-novie-box]').waitFor({ timeout: 8000 });
      if (await page.locator('[data-novie-box]').inputValue()) await page.locator('[data-novie-box]').fill('');
      await page.locator('[data-novie-speak="off"]').waitFor({ timeout: 8000 });
    }
    await page.evaluate(() => { window.__hold = 'asking'; });
    await page.locator(speak).tap();
    await page.locator('[data-novie-hears="asking"]').waitFor();
    await page.screenshot({ path: path.join(OUT, '390x844-dark-1b-asking.png') });
    check(wrong.length === 0, 'every way out: no error', wrong.slice(0, 3));
    await ctx.close();
  } catch (e) { check(false, `every way out: ${String(e).split('\n')[0]}`); } finally { child.kill(); }
}

/** Something comes over the message box while he speaks, on a phone: a new device's card, which has the box make way on a low view, or a list he opens. The microphone is never open
 *  without a way to shut it on the screen. */
async function covered(browser) {
  const SIDEWAYS = { width: 568, height: 320, phone: true }, UPRIGHT = { width: 393, height: 852, phone: true };
  const soon = (ms) => new Date(Date.now() + ms).toISOString().replace(/\.\d+/, '');
  const asking = { keys: { most: 8, asking: { ask: 'k_3Fq9sT2vXa7LmC4pRw8JdN', name: 'Windows', since: soon(0), until: soon(300000) }, list: [{ ask: null, name: null, at: null, noted: true }] } };
  /** A button that is whole on the screen, with nothing over it. */
  const reach = (page, sel) => page.evaluate((x) => { const b = document.querySelector(x); if (!b?.getClientRects().length) return false; const q = b.getBoundingClientRect(); return q.top >= 0 && q.bottom <= innerHeight + 0.5 && b.contains(document.elementFromPoint(q.left + q.width / 2, q.top + q.height / 2)); }, sel);
  for (const [name, size] of [['sideways', SIDEWAYS], ['upright', UPRIGHT]]) {
    const { child, base } = await stub(true);
    try {
      const { ctx, page, wrong } = await openChat(browser, base, size, 'dark', name === 'sideways' ? 'de-DE' : 'en-GB');
      await page.locator(speak).tap(); await page.locator('[data-novie-hears="listening"]').waitFor();
      await door(base, { falsely: { state: asking } }); await page.evaluate(() => window.dispatchEvent(new Event('online')));
      await page.locator('[data-novie-new-device]').waitFor({ timeout: 10000 }); await page.waitForTimeout(500);
      check(await live(page) === 1 && await reach(page, '[data-novie-hear-cancel]') && await reach(page, speak), `covered, ${name}: a new device asks while he speaks, and both ways to shut the microphone are in reach`, await live(page));
      await page.screenshot({ path: path.join(OUT, `covered-${name}-card.png`) });
      await page.locator('[data-novie-hear-cancel]').tap(); await page.waitForTimeout(400);
      check(await live(page) === 0, `covered, ${name}: one press shuts it`);
      if (name === 'sideways') check(!(await page.locator('[data-novie-box]').isVisible()), 'covered, sideways: then the message box makes way for the card');
      await door(base, { falsely: null }); await page.evaluate(() => window.dispatchEvent(new Event('online'))); await page.locator('[data-novie-new-device]').waitFor({ state: 'detached', timeout: 10000 });
      check(!wrong.length, `covered, ${name}: no error`, wrong); await ctx.close();
    } catch (e) { check(false, `covered, ${name}: ${String(e).split('\n')[0]}`); } finally { child.kill(); }
  }
  const { child, base } = await stub(true);
  try {
    const { ctx, page } = await openChat(browser, base, UPRIGHT, 'dark');
    await page.locator('[data-novie-box]').fill('#list Garden shed'); await page.locator('[data-novie-send]').tap();
    const tile = page.locator('[data-novie-thing-card]').first(); await tile.waitFor({ timeout: 15000 }); await page.locator('[data-novie-stop]').waitFor({ state: 'detached', timeout: 15000 });
    await page.locator(speak).tap(); await page.locator('[data-novie-hears="listening"]').waitFor(); await page.waitForTimeout(1200);
    await tile.tap(); await page.locator('[data-novie-thing-pane="sheet"]').waitFor({ timeout: 8000 }); await page.waitForTimeout(400);
    check(await live(page) === 0, 'covered, a list: he opens one while he speaks, and the microphone is shut', await live(page));
    await page.keyboard.press('Escape'); await page.locator('[data-novie-thing-pane]').waitFor({ state: 'detached', timeout: 6000 });
    for (let i = 0; i < 80 && await page.locator('[data-novie-box]').inputValue() !== WORDS; i += 1) await page.waitForTimeout(100);
    check(await page.locator('[data-novie-box]').inputValue() === WORDS, 'covered, a list: what he had said is in the box');
    await ctx.close();
  } catch (e) { check(false, `covered, a list: ${String(e).split('\n')[0]}`); } finally { child.kill(); }
}

async function off(browser) {
  const { child, base } = await stub(false);
  try {
    const { ctx, page } = await openChat(browser, base, { width: 1280, height: 720 }, 'dark');
    await page.waitForTimeout(500);
    check(await page.locator(speak).count() === 0 && await page.locator('[data-novie-send]').count() === 1, 'switched off: no microphone, Send as before');
    check(!/novieHears/.test(await (await fetch(`${base}/api/features`)).text()), 'switched off: no hint in the feature list');
    await ctx.close();
  } catch (e) { check(false, `off: ${String(e).split('\n')[0]}`); } finally { child.kill(); }
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined, args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'] });
  try {
    const wanted = SIZES.filter((s) => !process.env.QA_SIZE || process.env.QA_SIZE.split(',').includes(s.name));
    await Promise.all([off(browser), covered(browser), shutting(browser), themed(browser), languages(browser), ...wanted.map(async (size) => { for (const scheme of ['dark', 'light']) await walk(browser, size, scheme); })]);
  } finally { await browser.close(); }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
