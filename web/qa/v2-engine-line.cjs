#!/usr/bin/env node
// Browser QA for the engine's part of the live line (A53), on qa/v2-stub-server.cjs ("QA engine <case>": made up). 390 and 1440 wide, dark and
// light, and the long case in every language on a phone. Screenshots go to QA_SHOTS. One "PASS: ..." line per check.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || path.join(require('node:os').tmpdir(), 'noevia-qa-shots', 'engine-line');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

async function run(browser, port, { width, height, scheme, locale = 'en-GB' }) {
  const base = `http://127.0.0.1:${port}`;
  const en = locale === 'en-GB';
  const tag = `${width}-${scheme}${en ? '' : `-${locale}`}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_APPEARANCE: scheme }, stdio: 'ignore' });
  let ctx;
  try {
    for (let i = 0; ; i++) {
      try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ }
      if (i > 100) throw new Error('the stub server did not start');
      await new Promise((r) => setTimeout(r, 100));
    }
    await fetch(`${base}/api/auth/login/password`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'qa-v2', password: 'qa-v2-password' }) });
    ctx = await browser.newContext({ viewport: { width, height }, colorScheme: scheme, locale, hasTouch: width < 768 });
    const p = await ctx.newPage();
    p.on('pageerror', (e) => check(false, `${tag}: page error ${e.message}`));
    fs.mkdirSync(SHOTS, { recursive: true });
    const shot = (name) => p.screenshot({ path: path.join(SHOTS, `engine-${tag}-${name}.png`) });
    const line = p.locator('[data-engine-line]');
    const at = (code) => p.locator(`[data-engine-line="${code}"]`).waitFor({ timeout: 9000 });
    const send = async (text) => {
      await p.locator('button[aria-label]').first().waitFor();
      const before = await p.locator('[data-role="user"]').count();
      await p.locator('.composer textarea').fill(text);
      for (let i = 0; i < 3; i++) {
        await p.locator('.composer textarea').press('Enter');
        if (await p.waitForFunction((n) => document.querySelectorAll('[data-role="user"]').length > n, before, { timeout: 4000 }).then(() => true, () => false)) return;
      }
      throw new Error('the message was not sent');
    };
    const answered = async () => { await p.waitForFunction(() => { const all = document.querySelectorAll('[data-role="assistant"]'); const l = all[all.length - 1]; return l && !l.dataset.streaming && l.querySelector('[data-reply-actions]'); }, null, { timeout: 20000 }); };
    const fits = () => p.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1);
    // What is seen: the line for screen readers says the same once more.
    const words = () => line.evaluate((el) => { const seen = el.cloneNode(true); seen.querySelectorAll('.sr-only').forEach((x) => x.remove()); return [...seen.querySelectorAll('span, dt, dd')].filter((x) => !x.children.length).map((x) => x.textContent).join(' ').replace(/\s+/g, ' ').trim(); });

    await p.goto(`${base}/#/chat`);
    await p.locator('.composer textarea').waitFor({ timeout: 15000 });
    const later = p.getByRole('button', { name: 'Set up later' });
    if (await later.count()) await later.click();
    await send('Hello');
    await answered();
    await send('QA engine long');
    await p.waitForTimeout(900);
    check(await line.count() === 0 && await p.locator('[data-wait]').count() === 0, `${tag}: nothing is said for the first two seconds`);
    await at('wait-chat'); await p.waitForTimeout(250); await shot('1-in-line');
    await at('waking'); await p.waitForTimeout(250); await shot('2-waking');
    await at('read-slept'); await p.waitForTimeout(250);
    if (en) check(/^I was asleep, so I’m reading our whole chat again\. About 6 minutes\. Please keep this page open\.$/.test(await words()), `${tag}: the long case reads "${await words()}"`);
    check(await fits(), `${tag}: it fits`);
    await shot('3-reading');
    await line.locator('button').click();
    await p.waitForFunction(() => /45/.test(document.querySelector('[data-engine-line]')?.textContent ?? ''), null, { timeout: 5000 });
    await p.waitForTimeout(250);
    if (en) check(/45%, about 3 minutes to go\./.test(await words()), `${tag}: halfway "${await words()}"`);
    check(await line.locator('dl dt').count() >= 5, `${tag}: a tap opens the numbers`);
    check(await fits(), `${tag}: the numbers fit`);
    await shot('4-opened');
    await answered();
    check(await line.count() === 0, `${tag}: the line is gone when the words are there`);
    if (!en) return;
    for (const name of ['room', 'hold', 'odd', 'slow', 'again']) {
      await send(`QA engine ${name}`);
      await line.waitFor({ timeout: 6000 }); await p.waitForTimeout(200);
      check(await fits(), `${tag}: ${name}: "${await words()}"`);
      await shot(`5-${name}`);
      await answered();
    }
    await send('QA engine quick'); await answered();
    check(await p.locator('[data-engine-end]').count() === 0, `${tag}: a quick answer says nothing about the engine`);
    for (const name of ['restarted', 'noretry', 'full', 'held']) {
      await send(`QA engine ${name}`);
      const end = p.locator('[data-engine-end]').last();
      await end.waitFor({ timeout: 6000 }); await p.waitForTimeout(200);
      check(await end.locator('button').count() === (name === 'noretry' ? 0 : 1), `${tag}: ${name}: "${(await end.innerText()).replace(/\s+/g, ' ')}"`);
      await shot(`6-${name}`);
    }
    await send('QA engine place');
    await p.waitForFunction(() => /number 3 in line/.test(document.querySelector('[data-engine-line]')?.textContent ?? ''), null, { timeout: 6000 });
    check(await p.locator('[data-engine-line], [data-queue], [data-wait]').count() === 1, `${tag}: the place, in one line: "${await words()}"`);
    await shot('9-place');
    await p.waitForFunction(() => /number 2 in line/.test(document.querySelector('[data-engine-line]')?.textContent ?? ''), null, { timeout: 6000 });
    check(await p.locator('[data-engine-line], [data-queue], [data-wait]').count() === 1, `${tag}: the feed has ended, the place goes on: "${await words()}"`);
    await answered();
    await send('QA engine length'); await p.locator('[data-engine-end="length"]').waitFor({ timeout: 6000 }); await shot('6-length');
    await send('QA engine toolong');
    const shorten = p.locator('[data-engine-end="too-long"] button').last();
    await shorten.waitFor({ timeout: 6000 }); await p.waitForTimeout(200); await shot('7-too-long');
    await shorten.click();
    // An older reply has the same words: the end of this one is that its notice goes.
    await p.locator('[data-engine-end="too-long"]').waitFor({ state: 'detached', timeout: 20000 });
    await p.locator('[data-role="assistant"]').last().filter({ hasText: 'Every two weeks' }).waitFor({ timeout: 15000 });
    await answered();
    check(await p.locator('[data-engine-end="too-long"]').count() === 0, `${tag}: "Shorten it" shortens and brings the answer`);
    await shot('8-shortened');
  } catch (e) {
    // What the page really showed, so that a failure explains itself.
    const page = ctx?.pages()[0];
    if (page) {
      await page.screenshot({ path: path.join(SHOTS, `engine-${tag}-failed.png`) }).catch(() => undefined);
      console.log(`SEEN ${tag}: ${(await page.evaluate(() => document.body.innerText).catch(() => '')).slice(-600).replace(/\s+/g, ' ')}`);
    }
    throw e;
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
  for (const locale of ['de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) jobs.push({ scheme: 'dark', locale, ...phone });
  let port = PORT;
  await Promise.all([0, 1, 2].map(async () => {
    for (let job = jobs.shift(); job; job = jobs.shift()) await run(browser, port++, job).catch((e) => check(false, `script error (${job.width} ${job.scheme} ${job.locale ?? ''}): ${e && e.stack ? e.stack : e}`));
  }));
  await browser.close();
  console.log(failed ? `${failed} check(s) failed` : 'QA passed');
  process.exit(failed ? 1 : 0);
})();
