#!/usr/bin/env node
// Browser check: the slots of a loaded model (context used, drafts accepted) in Engine > Live and in the engine panel, and what a chat says while its model is loaded first.
// Phone and computer, light and dark, against the stub's synthetic readings (QA_ENGINE_SLOTS, QA_QUEUE=cold). QA_SHOTS=<dir> keeps the pictures.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let BASE = '';
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
const phone = (width, height) => ({ viewport: { width, height }, isMobile: true, hasTouch: true });
const SIZES = { desktop: { viewport: { width: 1280, height: 720 } }, wide: { viewport: { width: 1440, height: 900 } }, phone: phone(390, 844), low: phone(568, 320), tablet: phone(820, 1180) };

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); } };

async function startStub(env) {
  const port = await freePort();
  BASE = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_ENGINE_VIEW: '1', ...env }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return child; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

async function open(browser, size, scheme, hash, locale) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme, ...(locale ? { locale } : {}) });
  await ctx.addInitScript((v) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(v)); } catch { /* no storage */ } }, scheme);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.goto(`${BASE}/${hash}`);
  await p.locator('input[autocomplete^="username"], form button, [data-engine-live], textarea').first().waitFor({ state: 'visible', timeout: 45000 });
  await p.waitForTimeout(500);
  if (!(await p.locator('[data-engine-live], textarea').count())) {
    if (!(await p.locator('input[autocomplete="current-password"]').count())) await p.getByRole('button', { name: /password|Passwort|mot de passe|senha/i }).first().click();
    await p.locator('input[autocomplete^="username"]').fill('qa-v2');
    await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
    await p.locator('button[type=submit]').click();
    await p.waitForTimeout(1500);
    const later = p.getByRole('button', { name: /Set up later|Später|plus tard|più tardi|depois|mais tarde/i });
    if (await later.count()) { await later.click(); await p.waitForTimeout(800); }
    await p.goto(`${BASE}/${hash}`);
  }
  await p.waitForTimeout(800);
  return { ctx, p, errors };
}
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
/** Texts of the slots that do not fit their own box. */
const cut = (p) => p.evaluate(() => [...document.querySelectorAll('[data-engine-slots] :is(dt,dd,span,p)')].filter((e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).display !== 'inline').map((e) => e.textContent));

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let server; let browser;
  // QA_BEFORE=1 only takes the pictures, for a build from before this change (QA_DIST).
  const before = process.env.QA_BEFORE === '1';
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    if (before) {
      for (const [env, hash, name] of [[{ QA_ENGINE_SLOTS: '1' }, '#/engine/live', 'live'], [{ QA_QUEUE: 'cold' }, '#/chat', 'load']]) {
        server = await startStub(env);
        for (const size of ['desktop', 'phone']) {
          const { ctx, p } = await open(browser, size, 'dark', hash);
          if (name === 'load') { await p.locator('textarea').first().fill('What should I cook tonight?'); await p.keyboard.press('Enter'); await p.waitForTimeout(3000); } else await p.locator('[data-engine-now]').scrollIntoViewIfNeeded();
          await p.waitForTimeout(400);
          await shot(p, `before-${name}-${size}`);
          await ctx.close();
        }
        await stopStub(server); server = null;
      }
      return;
    }
    for (const mode of ['1', 'new', 'part']) {
      server = await startStub({ QA_ENGINE_SLOTS: mode, ...(mode === '1' ? {} : { QA_ENGINE_ACTIVITY: 'idle' }) });
      const views = mode === '1' ? [['desktop', 'light'], ['desktop', 'dark'], ['wide', 'light'], ['phone', 'light'], ['phone', 'dark'], ['low', 'light'], ['tablet', 'light'], ['phone', 'light', 'de-DE'], ['phone', 'light', 'fr-FR'], ['phone', 'light', 'it-IT'], ['phone', 'light', 'pt-BR']] : [['phone', 'light'], ['desktop', 'dark']];
      for (const [size, scheme, locale] of views) {
        const at = `${mode} ${size} ${scheme}${locale ? ` ${locale}` : ''}`;
        const { ctx, p, errors } = await open(browser, size, scheme, '#/engine/live', locale);
        const slots = p.locator('[data-engine-now] [data-engine-slots]');
        await slots.waitFor({ state: 'visible', timeout: 30000 });
        await slots.scrollIntoViewIfNeeded();
        await p.waitForTimeout(300);
        check(await slots.locator('[data-slot-id]').count() === 2, `${at}: two slots`);
        if (!locale) {
          const text = await slots.innerText();
          check(mode === '1' ? /151\.2K of 262\.1K/.test(text) && /60% · last 20 replies/.test(text) : mode === 'new' ? /0 of 262\.1K/.test(text) && /none yet/.test(text) : /Not measured/.test(text) && /51% · last reply/.test(text), `${at}: the figures are said`);
        }
        const lost = await cut(p);
        check(lost.length === 0, `${at}: nothing is cut off ${lost.join(' | ')}`);
        const tall = await p.evaluate(() => [...document.querySelectorAll('[data-engine-now] [data-engine-slots] :is(dt,dd)')].filter((e) => e.getBoundingClientRect().height > 24).map((e) => e.textContent));
        check(tall.length === 0, `${at}: every figure fits on one line ${tall.join(' | ')}`);
        check(await overflow(p) <= 0, `${at}: no sideways scroll`);
        await shot(p, `live-${at.replace(/ /g, '-')}`);
        if (mode === '1' && !locale) {
          await p.keyboard.press('Control+Shift+E');
          const panel = p.locator('[data-drawer-slots]');
          const there = await panel.waitFor({ state: 'visible', timeout: 8000 }).then(() => true, () => false);
          check(there, `${at}: the engine panel shows them too`);
          if (there) { await panel.scrollIntoViewIfNeeded(); await p.waitForTimeout(500); check((await cut(p)).length === 0, `${at}: panel, nothing is cut off`); check(await p.locator('[data-metric="context"]').count() === 0, `${at}: no second context figure beside them`); await shot(p, `panel-${at.replace(/ /g, '-')}`); }
        }
        check(errors.length === 0, `${at}: no page errors ${errors.join(' | ')}`);
        await ctx.close();
      }
      await stopStub(server); server = null;
    }
    for (const mode of ['cold', 'coldfirst']) {
      server = await startStub({ QA_QUEUE: mode });
      for (const [size, scheme, locale] of [['desktop', 'light'], ['phone', 'light'], ['phone', 'dark'], ['low', 'light'], ['phone', 'light', 'de-DE']]) {
        const at = `${mode} ${size} ${scheme}${locale ? ` ${locale}` : ''}`;
        const { ctx, p, errors } = await open(browser, size, scheme, '#/chat', locale);
        await p.locator('textarea').first().fill('What should I cook tonight?');
        await p.keyboard.press('Enter');
        const load = p.locator('[data-wait="loadingModel"]');
        const loading = await load.waitFor({ state: 'visible', timeout: 5000 }).then(() => load.innerText(), () => '');
        if (!locale) check(loading === (mode === 'cold' ? 'Just waking up. About 38 s, then I\'m all yours.' : 'Just waking up. The first answer takes a little longer.'), `${at}: the load is said plainly: ${loading}`);
        check(await p.locator('[role="status"][data-queue]').count() === 0, `${at}: no place in line while it loads`);
        await shot(p, `load-${at.replace(/ /g, '-')}`);
        const ready = await p.locator('[data-wait="modelReady"]').waitFor({ state: 'visible', timeout: 6000 }).then(() => true, () => false);
        check(ready, `${at}: then that it is reading`);
        if (mode === 'cold') await shot(p, `ready-${at.replace(/ /g, '-')}`);
        const gone = await p.locator('[data-wait]').waitFor({ state: 'detached', timeout: 8000 }).then(() => true, () => false);
        check(gone, `${at}: the words go with the reply`);
        check(await overflow(p) <= 0, `${at}: no sideways scroll`);
        check(errors.length === 0, `${at}: no page errors ${errors.join(' | ')}`);
        await ctx.close();
      }
      await stopStub(server); server = null;
    }
  } catch (e) { failed++; console.log(`FAIL: ${e.stack || e}`); } finally { if (server) server.kill(); if (browser) await browser.close(); }
  console.log(failed ? `${failed} FAILED` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})();
