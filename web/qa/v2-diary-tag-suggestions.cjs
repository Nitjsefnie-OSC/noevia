#!/usr/bin/env node
// Browser check for Diary tag suggestions: open a synthetic file, ask for tags, see them, Add one (it lands in the editor, unsaved), Dismiss one,
// then the empty and the failed answers, at 1440 and 390 wide. The page runs against the stub server's synthetic Diary; the suggestions route is
// answered by this script with synthetic lists (the real route is covered by the Rust route tests), so no real Diary or model is involved.
// Run from web/ with a built dist: QA_DIST=dist QA_SHOTS=<dir> PLAYWRIGHT_MODULE=<path> node qa/v2-diary-tag-suggestions.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || 'dist');
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const NOTE = '# Kayaking\n\nKayaking on the river. The river was calm, so the kayaking was easy.\nSee [[Trips/Lakes]].\n';

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(process.cwd(), 'qa/v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

(async () => {
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (const width of [1440, 390]) {
      const { child, base } = await startStub();
      const ctx = await browser.newContext({ viewport: { width, height: width === 1440 ? 960 : 844 }, isMobile: width < 860, hasTouch: width < 860, colorScheme: 'dark', reducedMotion: 'reduce', locale: 'en-GB', serviceWorkers: 'block' });
      await ctx.addInitScript(() => localStorage.setItem('noevia.v2.theme', JSON.stringify('dark')));
      const p = await ctx.newPage();
      let errors = 0, mode = 'list', asked = 0;
      p.setDefaultTimeout(8000);
      p.on('pageerror', () => errors++);
      await p.route('**/*', (r) => (new URL(r.request().url()).origin === base ? r.continue() : r.abort()));
      await p.route('**/api/diary/tag-suggestions', (r) => {
        asked++;
        if (mode === 'error') return r.fulfill({ status: 502, contentType: 'application/json', body: '{"error":"Diary storage is unavailable right now. Try again shortly."}' });
        const suggestions = mode === 'empty' ? [] : [{ tag: 'kayaking', score: 5 }, { tag: 'lakes', score: 4 }, { tag: 'trips', score: 4 }, { tag: 'river', score: 2 }];
        return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ path: 'Trip.md', source: 'saved-text', suggestions }) });
      });
      const shot = async (name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `diary-tags-${width}-${name}.png`) }); };
      const panel = p.locator('[data-diary-tag-suggestions]');
      const key = `w${width}`;
      try {
        await p.goto(base + '/#/chat'); await signIn(p);
        const res = await p.request.put(base + '/api/diary/file', { data: { path: 'Trip.md', version: null, content: NOTE }, headers: { Origin: base } });
        if (!res.ok()) throw new Error('seed');
        await p.goto(base + '/#/diary'); await p.getByRole('tab', { name: 'Files' }).click();
        await p.locator('nav[aria-label="Diary files"] button', { hasText: 'Trip.md' }).click();
        await panel.waitFor();
        await p.evaluate(() => document.fonts.ready);
        check(asked === 0, `${key} nothing asked on open`);
        await panel.scrollIntoViewIfNeeded(); await shot('1-idle');
        await panel.getByRole('button', { name: 'Suggest tags' }).click();
        await p.locator('[data-diary-tag-suggestion]').first().waitFor();
        check(await p.locator('[data-diary-tag-suggestion]').count() === 4, `${key} four suggestions listed`);
        await panel.scrollIntoViewIfNeeded(); await shot('2-suggestions');
        await p.getByRole('button', { name: 'Add #kayaking to this file' }).click();
        check(await p.locator('textarea').first().inputValue().then((v) => v.trimEnd().endsWith('#kayaking')), `${key} Add puts #kayaking in the editor`);
        check(await p.locator('[data-diary-tag-suggestion="kayaking"]').count() === 0, `${key} the added chip is gone`);
        await p.getByRole('button', { name: 'Dismiss #river' }).click();
        check(await p.locator('[data-diary-tag-suggestion="river"]').count() === 0, `${key} Dismiss removes the chip`);
        await panel.scrollIntoViewIfNeeded(); await shot('3-added-and-dismissed');
        mode = 'empty';
        await panel.getByRole('button', { name: 'Suggest again' }).click();
        await p.locator('[data-diary-tags-empty]').waitFor();
        await panel.scrollIntoViewIfNeeded(); await shot('4-empty');
        mode = 'error';
        await panel.getByRole('button', { name: 'Suggest again' }).click();
        await panel.locator('[role=alert]').waitFor();
        check(!/\/api\/|HTTP \d/.test(await panel.locator('[role=alert]').innerText()), `${key} the error is plain words`);
        await panel.scrollIntoViewIfNeeded(); await shot('5-error');
        const over = await p.evaluate(() => document.documentElement.scrollWidth - innerWidth);
        check(over <= 1 && !errors, `${key} no sideways scroll (${over}) and no page errors (${errors})`);
      } catch (e) { check(false, `${key} ${e.message}`); }
      await ctx.close(); child.kill();
    }
  } finally { await browser.close(); }
  console.log(failed ? `${failed} FAILED` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})();
