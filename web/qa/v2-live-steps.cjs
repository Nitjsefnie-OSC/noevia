#!/usr/bin/env node
// Browser QA for the live line (A53): the steps of a running answer in one line, opened, folded, after the answer, with many steps and with the
// Diary, on qa/v2-stub-server.cjs ("QA steps", "QA steps many", "QA steps diary": made up). 390 and 1440 wide, light and dark, one page with
// "Reduce motion", and the other eight languages on a phone. Screenshots go to QA_SHOTS. One "PASS: ..." line per check.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || path.join(require('node:os').tmpdir(), 'noevia-qa-shots', 'live-steps');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

async function run(browser, port, { width, height, scheme, locale = 'en-GB', reduce = false }) {
  const base = `http://127.0.0.1:${port}`;
  const en = locale === 'en-GB';
  const tag = `${width}-${scheme}${en ? '' : `-${locale}`}${reduce ? '-still' : ''}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_APPEARANCE: scheme }, stdio: 'ignore' });
  let ctx;
  try {
    for (let i = 0; ; i++) {
      try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ }
      if (i > 100) throw new Error('the stub server did not start');
      await new Promise((r) => setTimeout(r, 100));
    }
    await fetch(`${base}/api/auth/login/password`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'qa-v2', password: 'qa-v2-password' }) });
    ctx = await browser.newContext({ viewport: { width, height }, colorScheme: scheme, locale, hasTouch: width < 768, reducedMotion: reduce ? 'reduce' : 'no-preference' });
    const p = await ctx.newPage();
    p.on('pageerror', (e) => check(false, `${tag}: page error ${e.message}`));
    fs.mkdirSync(SHOTS, { recursive: true });
    const shot = (name) => p.screenshot({ path: path.join(SHOTS, `steps-${tag}-${name}.png`) });
    const toggle = p.locator('[data-steps-toggle]').last();
    const line = () => toggle.getAttribute('aria-label');
    const kind = (k) => p.waitForFunction((want) => { const all = document.querySelectorAll('[data-live-steps]'); const box = all[all.length - 1]; const at = Number(box?.style.getPropertyValue('--at')); return box?.dataset.liveSteps === 'running' && box.querySelectorAll('ol > li')[at]?.getAttribute('data-step') === want; }, k, { timeout: 9000 });
    const over = () => p.waitForFunction(() => { const all = document.querySelectorAll('[data-live-steps]'); return all[all.length - 1]?.dataset.liveSteps === 'over'; }, null, { timeout: 20000 });
    const send = async (text) => {
      const before = await p.locator('[data-role="user"]').count();
      await p.locator('.composer textarea').fill(text);
      for (let i = 0; i < 3; i++) {
        await p.locator('.composer textarea').press('Enter');
        if (await p.waitForFunction((n) => document.querySelectorAll('[data-role="user"]').length > n, before, { timeout: 4000 }).then(() => true, () => false)) return;
      }
      throw new Error('the message was not sent');
    };
    /** The folded window shows its one row, exactly. */
    const windowOk = () => p.evaluate(() => {
      const all = document.querySelectorAll('[data-live-steps]'); const box = all[all.length - 1];
      const win = box.querySelector('.nv-steps-window').getBoundingClientRect();
      const row = box.querySelectorAll('ol > li')[Number(box.style.getPropertyValue('--at'))].getBoundingClientRect();
      return Math.abs(win.height - 28) < 1 && Math.abs(row.top - win.top) < 1;
    });
    const wide = () => p.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1);

    await p.goto(`${base}/#/chat`);
    await p.locator('.composer textarea').waitFor({ timeout: 15000 });
    const later = p.getByRole('button', { name: 'Set up later' });
    if (await later.count()) await later.click();
    await send('QA steps');
    await kind('thinking'); await shot('1-thinking');
    await kind('searching');
    await p.waitForTimeout(400);
    if (en) check(await line() === 'Searching: trains to the lake', `${tag}: the line reads "${await line()}"`);
    check(await windowOk(), `${tag}: the folded line shows the current step`);
    const size = await toggle.boundingBox();
    check(size.height >= 44 && size.width >= 200, `${tag}: the whole line can be tapped (${Math.round(size.width)} x ${Math.round(size.height)})`);
    await shot('2-searching');
    await kind('terminal'); await p.waitForTimeout(350);
    const command = await line();
    check(command.endsWith('python3 route.py') && !/srv|private/.test(await p.locator('[data-live-steps]').last().innerHTML()), `${tag}: a command shows no folder ("${command}")`);
    await toggle.click(); await p.waitForTimeout(550);
    await shot('3-opened-running');
    check(await p.locator('[data-live-steps]').last().locator('li[data-step]').count() >= 4, `${tag}: the list has the steps so far`);
    await over(); await p.waitForTimeout(500);
    const sum = await p.locator('[data-steps-sum]').last().innerText();
    if (en) check(/^6 steps, \d+ s$/.test(sum), `${tag}: afterwards it reads "${sum}"`);
    check(await wide(), `${tag}: nothing runs over the side`);
    await shot('4-opened-after');
    const high = await p.locator('[data-live-steps]').last().evaluate((e) => ({ touch: matchMedia('(pointer: coarse)').matches, rows: [...e.querySelectorAll('button.nv-step-row')].map((r) => Math.round(r.getBoundingClientRect().height)) }));
    check(high.touch === (width < 768) && high.rows.length === 6 && high.rows.every((x) => x === (high.touch ? 44 : 28)), `${tag}: rows that open are ${high.touch ? 44 : 28} px high (${high.rows.join('/')})`);
    await p.locator('li[data-step="searching"] button').last().click(); await p.waitForTimeout(250);
    check(await p.locator('li[data-step="searching"] [data-step-inside]').last().isVisible(), `${tag}: a step opens to what was asked and what came back`);
    await shot('5-step-open');
    await toggle.click(); await p.waitForTimeout(550);
    check(await windowOk(), `${tag}: folded again it is one row`);
    await shot('6-folded-after');

    await send('QA steps diary');
    await kind('diary'); await p.waitForTimeout(350);
    if (en) check(await line() === 'Reading the Diary', `${tag}: with the Diary the line reads "${await line()}"`);
    const clean = () => p.locator('[data-live-steps]').last().evaluate((e) => !/harbour|October|2026/.test(e.outerHTML));
    check(await clean(), `${tag}: no word from around the Diary in the steps`);
    await shot('7-diary');
    await over(); await p.waitForTimeout(300);
    await toggle.click(); await p.waitForTimeout(550);
    if (en) check(await p.locator('[data-steps-sum]').last().innerText() === 'Read the Diary', `${tag}: afterwards no number and no time`);
    check(await clean() && await p.locator('[data-live-steps]').last().locator('li button').count() === 0, `${tag}: the opened list has no words and nothing to open`);
    await shot('8-diary-after');
    if (!en) return;

    await send('QA steps many');
    await p.waitForFunction(() => { const all = document.querySelectorAll('[data-live-steps]'); return all[all.length - 1].dataset.liveSteps === 'running' && /second list/.test(all[all.length - 1].textContent); }, null, { timeout: 9000 });
    await p.waitForTimeout(200);
    check(await p.locator('[data-steps-earlier]').last().innerText() === '16 earlier steps', `${tag}: the older steps are one row`);
    await shot('9-many');
    await over(); await p.waitForTimeout(300);
    check(await p.evaluate((still) => document.getAnimations().filter((a) => a.effect?.target?.closest?.('.nv-steps')).length === 0 || !still, reduce), `${tag}: nothing in the line keeps moving`);
  } finally {
    if (ctx) await ctx.close();
    server.kill();
  }
}

(async () => {
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
  const phone = { width: 390, height: 844 }; const desk = { width: 1440, height: 900 };
  const jobs = [];
  for (const size of [phone, desk]) for (const scheme of ['dark', 'light']) jobs.push({ scheme, ...size });
  jobs.push({ scheme: 'dark', reduce: true, ...phone });
  for (const locale of ['de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) jobs.push({ scheme: 'dark', locale, ...phone });
  let port = PORT;
  // Each has its own server and page, so three run side by side.
  await Promise.all([0, 1, 2].map(async () => {
    for (let job = jobs.shift(); job; job = jobs.shift()) await run(browser, port++, job).catch((e) => check(false, `script error (${job.width} ${job.scheme} ${job.locale ?? ''}): ${e && e.stack ? e.stack : e}`));
  }));
  await browser.close();
  console.log(failed ? `${failed} check(s) failed` : 'QA passed');
  process.exit(failed ? 1 : 0);
})();
