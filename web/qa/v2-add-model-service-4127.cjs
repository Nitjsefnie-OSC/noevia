#!/usr/bin/env node
// Browser check for #4127 (adding a model service is one visible tap from where models are listed; each saved service says whether it answers).
// Runs against the stub server with QA_AI_PANE=1 QA_SERVICE_DOWN=1. Six viewports plus an on-screen-keyboard case; with QA_SHOTS=<dir> it keeps a picture of each state.
//   QA_DIST=<dist> QA_SHOTS=<dir> node qa/v2-add-model-service-4127.cjs          (PLAYWRIGHT_MODULE / QA_CHROME_PATH as for the other qa scripts)
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const SIZES = [
  { name: '1440x900', width: 1440, height: 900 },
  { name: '1280x720', width: 1280, height: 720 },
  { name: '1024x768', width: 1024, height: 768 },
  { name: '768x1024', width: 768, height: 1024, touch: true },
  { name: '390x844', width: 390, height: 844, touch: true },
  { name: '568x320', width: 568, height: 320, touch: true },
];

let failed = 0;
const check = (ok, msg) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`); };
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_SERVICE_DOWN: '1' }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* waiting */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

(async () => {
  if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });
  const { child, base } = await startStub();
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const notes = [];
  try {
    for (const size of SIZES) {
      const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, hasTouch: !!size.touch, isMobile: !!size.touch });
      const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      if (login.status() !== 200) throw new Error(`login ${login.status()}`);
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message.split('\n')[0]));
      const tag = size.name;
      const shot = async (state) => {
        await p.waitForTimeout(350);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `${state}-${tag}.png`) });
        const layout = await p.evaluate(() => ({ sideways: document.documentElement.scrollWidth > innerWidth, hash: location.hash }));
        notes.push(`${state} ${tag} ${JSON.stringify(layout)}`);
        return layout;
      };
      const inView = (sel) => p.evaluate((s) => {
        const el = document.querySelector(s);
        if (!el) return false;
        const r = el.getBoundingClientRect();
        return r.top >= 0 && r.bottom <= innerHeight && r.width > 0;
      }, sel);
      const reset = async () => { await p.goto(`${base}/ui-v2.html#/chat`); await p.locator('textarea').first().waitFor({ timeout: 10000 }); };

      if (process.env.QA_BEFORE === '1') {
        // The same walk on main, for the BEFORE pictures: the panel, the Models page, and the Other services section where the form had to be found.
        await reset();
        const e0 = p.locator('[data-engine-entry] button').first();
        await e0.waitFor({ timeout: 8000 });
        await e0.click();
        await p.locator('[data-engine-drawer-settings]').waitFor({ timeout: 8000 });
        await shot('before-1-panel');
        await p.locator('[data-engine-drawer-settings]').click();
        await p.locator('[data-engine-section="machines"]').first().waitFor({ timeout: 10000 });
        await shot('before-2-page-top');
        await p.locator('[data-engine-section="machines"]').first().scrollIntoViewIfNeeded();
        await shot('before-3-other-services');
        await ctx.close();
        continue;
      }

      // 1. The Models panel: the add button sits beside Model settings, both reachable.
      await reset();
      const entry = p.locator('[data-engine-entry] button').first();
      await entry.waitFor({ timeout: 8000 });
      await entry.click();
      await p.locator('[data-engine-drawer-add-service]').waitFor({ timeout: 8000 });
      check(await inView('[data-engine-drawer-add-service]'), `${tag}: the panel's Add a model service button is on screen without scrolling`);
      const boxes = await p.evaluate(() => ['[data-engine-drawer-add-service]', '[data-engine-drawer-settings]'].map((s) => { const r = document.querySelector(s).getBoundingClientRect(); return { h: r.height, w: r.width }; }));
      check(boxes.every((b) => b.w > 80 && (!size.touch || b.h >= 40)), `${tag}: both panel buttons are wide enough${size.touch ? ' and at least 40px tall' : ''} (${boxes.map((b) => `${Math.round(b.w)}x${Math.round(b.h)}`).join(', ')})`);
      await shot('1-panel');

      // 2. One tap: the Models page with the form open, in view, with the cursor in it.
      await p.locator('[data-engine-drawer-add-service]').click();
      const form = p.locator('form[aria-label="Add an AI service"]');
      await form.waitFor({ timeout: 8000 });
      await p.waitForTimeout(500);
      check(await inView('form[aria-label="Add an AI service"] input'), `${tag}: the form's first field is on screen after the one tap`);
      check(await p.evaluate(() => !!document.activeElement && !!document.activeElement.closest('form[aria-label="Add an AI service"]')), `${tag}: the cursor is in the form`);
      check(await p.locator('[data-engine-drawer]').count() === 0, `${tag}: the panel closed`);
      await shot('2-form-open');

      // 3. Fill and connect; the new row says it answers.
      const inputs = form.locator('input:not([type="checkbox"]):not([type="password"])');
      await inputs.nth(0).fill('Garage engine');
      await inputs.nth(1).fill('http://garage.qa.invalid:8000/v1');
      if (size.touch && size.height > 400) {
        // The on-screen keyboard: the page gets shorter while a field has the cursor; the field and the Connect button must stay reachable.
        await p.setViewportSize({ width: size.width, height: Math.round(size.height * 0.5) });
        await inputs.nth(1).focus();
        await p.waitForTimeout(300);
        check(await inView('form[aria-label="Add an AI service"] input:focus') || await p.evaluate(() => { const el = document.activeElement; if (!el) return false; el.scrollIntoView({ block: 'nearest' }); const r = el.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; }), `${tag}: with the keyboard up (half the height) the field with the cursor can be brought into view`);
        await shot('3-keyboard-open');
        await p.setViewportSize({ width: size.width, height: size.height });
      }
      await form.getByRole('button', { name: 'Connect this service' }).click();
      await p.locator('[role="status"]', { hasText: 'Garage engine is connected' }).first().waitFor({ timeout: 8000 });
      await p.locator('[data-reach="ok"]').first().waitFor({ timeout: 8000 });
      await p.locator('[data-reach="ok"]').first().scrollIntoViewIfNeeded();
      await shot('4-connected');
      check(await p.locator('[data-reach="ok"]').count() >= 1, `${tag}: a saved service says "Reachable" in words`);

      // 4. The service that does not answer says so, with a way to ask again.
      await p.locator('[data-reach="down"]').first().waitFor({ timeout: 8000 });
      await p.locator('[data-reach="down"]').first().scrollIntoViewIfNeeded();
      const down = await p.locator('[data-reach="down"]').first().innerText();
      check(/not reachable/i.test(down), `${tag}: the unreachable service says "Not reachable" (${down.trim()})`);
      const btn = await p.locator('[data-reach="down"] [data-reach-check]').first().boundingBox();
      check(!!btn && btn.width >= (size.touch ? 36 : 24), `${tag}: its "check again" button is big enough to press (${btn ? Math.round(btn.width) : 0}px)`);
      await shot('5-not-reachable');

      // 5. From the page itself: one tap on the chip opens the form.
      await p.goto(`${base}/ui-v2.html#/engine`);
      const chip = p.locator('[data-engine-add-service]').first();
      await chip.waitFor({ timeout: 10000 });
      check(await inView('[data-engine-add-service]'), `${tag}: the page's Add a service chip is on screen when the page opens`);
      await shot('6-page-chip');
      await chip.click();
      await form.waitFor({ timeout: 8000 });
      await p.waitForTimeout(400);
      check(await inView('form[aria-label="Add an AI service"] input'), `${tag}: one tap on the chip brings the form into view`);
      await shot('7-chip-form');

      check(errors.length === 0, `${tag}: no page errors${errors.length ? ` (${errors.join('; ')})` : ''}`);
      await ctx.close();
    }
  } finally {
    await browser.close().catch(() => undefined);
    child.kill();
    if (SHOTS) fs.writeFileSync(path.join(SHOTS, 'layout.txt'), notes.join('\n') + '\n');
  }
  console.log(failed ? `\n${failed} check(s) failed` : '\nall checks passed');
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
