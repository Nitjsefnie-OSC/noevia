#!/usr/bin/env node
// Settings > Mail ("Connect Gmail"), a real browser against the stub's made-up mail service. Google's page is a made-up one too (page.route): nothing leaves this machine.
// Checked: the way there and back in the same window, that nothing of Google's stays in the address or the history, each state and each result, the browser's own Back,
// coming back signed out, disconnecting, and that nothing sticks out at 1280, 393 and 320 (German), dark and light. Pictures when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-connect-gmail.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const CODE = 'made-up-code-7Q';
const RESULTS = ['cancelled', 'other_account', 'rights', 'too_old', 'not_here', 'project', 'switched_off', 'service', 'failed', '<b>made-up</b>'];
const PAGE = `<!doctype html><title>Made-up page</title><h1>Not Google</h1>${['connected', ...RESULTS].map((r, i) => `<a id="r${i}" href="BASE/api/mail/google/back?code=${CODE}&state=made-up&result=${encodeURIComponent(r)}">${i}</a> `).join('')}`;

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

async function startStub(port, env) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_CLI_RUNNER: '1', ...env }, stdio: ['ignore', 'inherit', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`http://127.0.0.1:${port}/api/ready`)).status < 500) return server; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  server.kill();
  throw new Error('stub server did not start');
}

async function run(browser, name, { on = true, theme = 'light', ...opts }) {
  const port = takePort();
  const server = await startStub(port, on ? { QA_MAIL: '1' } : {});
  const base = `http://127.0.0.1:${port}`;
  const phone = !!opts.isMobile, german = opts.locale === 'de-DE';
  const ctx = await browser.newContext({ colorScheme: theme, reducedMotion: 'reduce', locale: 'en-GB', ...opts });
  try {
    const set = (data) => ctx.request.post(`${base}/api/qa-mail`, { data });
    const signIn = () => ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    if ((await signIn()).status() !== 200) throw new Error('login');
    await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, theme);
    const outside = [];
    await ctx.route(/^https?:\/\/(?!127\.0\.0\.1)/, (route) => {
      outside.push(route.request().url());
      return route.request().url().startsWith('https://accounts.google.com/') ? route.fulfill({ contentType: 'text/html', body: PAGE.replaceAll('BASE', base) }) : route.abort();
    });
    const p = await ctx.newPage();
    const errors = [], logged = [];
    p.on('pageerror', (e) => errors.push(e.message));
    p.on('console', (m) => logged.push(m.text()));
    const card = p.locator('[data-mail="his"]');
    const place = phone ? '#/settings/accounts-ai#mail' : '#/settings/mail';
    const open = async () => { await p.goto('about:blank'); await p.goto(`${base}/${place}`); await card.waitFor({ timeout: 20000 }); await p.waitForTimeout(500); };
    const said = async () => (await p.locator('[data-mail-note]').first().innerText({ timeout: 5000 }).catch(() => '')).trim();
    const shot = async (step) => {
      const wide = await p.evaluate(() => {
        const pane = document.querySelector('[data-mail-pane]'); const edge = pane.getBoundingClientRect().right + 1;
        const small = [...pane.querySelectorAll('button, a')].filter((b) => b.getBoundingClientRect().height < 43.5).length;
        return { page: document.documentElement.scrollWidth - window.innerWidth, out: [...pane.querySelectorAll('*:not(.sr-only)')].filter((e) => e.getBoundingClientRect().right > edge).length, small };
      });
      check(wide.page <= 0 && wide.out === 0 && (!phone || wide.small === 0), `${name} ${step}: nothing sticks out${phone ? ', buttons are touch-sized' : ''} ${JSON.stringify(wide)}`);
      if (!SHOTS) return;
      fs.mkdirSync(SHOTS, { recursive: true });
      await p.screenshot({ path: path.join(SHOTS, `mail-${name}-${step}.png`) });
      // The whole card, on a phone longer than the screen.
      if (!phone) return;
      await p.setViewportSize({ width: opts.viewport.width, height: 1700 }); await p.waitForTimeout(250);
      await p.locator('[data-collapsible-section="mail"]').screenshot({ path: path.join(SHOTS, `mail-${name}-${step}-card.png`) });
      await p.setViewportSize(opts.viewport); await p.waitForTimeout(150);
    };

    if (!on) {
      await p.goto(`${base}/${place}`);
      await p.locator('[data-settings-page]').waitFor({ timeout: 20000 });
      await p.waitForTimeout(1500);
      check((await p.locator('[data-mail-pane], [data-collapsible-section="mail"], [data-settings-page-btn="mail"]').count()) === 0, `${name}: without the server's yes nothing of it shows`);
      check(phone || p.url().endsWith('#/settings/providers'), `${name}: its address opens the page beside it`);
      return;
    }

    await open();
    await shot('1-before');
    const sizes = await card.locator('[data-mail-before] li').evaluateAll((l) => l.map((e) => getComputedStyle(e).fontSize + getComputedStyle(e).color));
    check(sizes.length === 4 && new Set(sizes).size === 1, `${name}: four sentences before the first Connect, one size`);

    await p.locator('[data-mail-connect]').click();
    await p.waitForURL(/^https:\/\/accounts\.google\.com\//);
    check(p.frames().length === 1 && ctx.pages().length === 1, `${name}: Google's page is the page itself, in the same window`);
    await p.goBack();
    await card.waitFor();
    await p.waitForFunction(() => document.querySelector('[data-mail="his"]')?.dataset.mailState === 'waiting', null, { timeout: 10000 });
    check(await p.locator('[data-mail-connect]').isEnabled(), `${name}: back without an answer, it can be started again`);
    await shot('2-waiting');
    await p.locator('[data-mail-connect]').click();
    await p.waitForURL(/^https:\/\/accounts\.google\.com\//);
    await p.locator('#r0').click();
    await p.waitForFunction(() => document.querySelector('[data-mail="his"]')?.dataset.mailState === 'connected', null, { timeout: 20000 });
    await p.waitForTimeout(600);
    check(p.url() === `${base}/${place}`, `${name}: the result is out of the address (${p.url().replace(base, '')})`);
    check((await said()).length > 10, `${name}: said once: ${await said()}`);
    const inView = await card.evaluate((e) => { const r = e.getBoundingClientRect(); return r.top >= 0 && r.top < window.innerHeight * 0.7; });
    check(inView, `${name}: he lands on this very line`);
    await shot('3-connected');
    const kept = await p.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }));
    check(!kept.includes(CODE) && !logged.join(' ').includes(CODE), `${name}: nothing of Google's is kept or logged`);
    await p.reload(); await card.waitFor(); await p.waitForTimeout(500);
    check((await said()) === '', `${name}: and not said again`);

    await p.locator('[data-mail-disconnect]').click();
    await p.getByRole('alertdialog').waitFor();
    await p.waitForTimeout(300);
    await shot('4-ask');
    await set({ end: 'here' });
    await p.locator('[data-mail-disconnect-yes]').click();
    await p.locator('[data-mail-google]').waitFor();
    check((await p.locator('[data-mail-google]').getAttribute('href')) === 'https://myaccount.google.com/connections', `${name}: the link to Google is the fixed one`);
    await shot('5-disconnected-here');
    await p.locator('[data-mail-pane]').evaluate(() => 0);

    const day = 86400000, ago = (ms) => new Date(Date.now() - ms).toISOString();
    const on1 = { state: 'connected', address: 'a.rather.long.name.for.a.mailbox@mail.example.org', since: ago(20 * day), lastRead: ago(5 * 60000), rights: ['read'], checkedAt: ago(0) };
    await set({ accounts: { his: on1, novie: { state: 'connected', address: 'novie@example.org', since: ago(3 * day), rights: ['modify'], checkedAt: ago(0) } } });
    await open();
    check((await p.locator('[data-mail]').count()) === 2, `${name}: two mailboxes`);
    await shot('6-both');
    await set({ accounts: { his: { state: 'ended', address: 'someone@example.org', endedAt: ago(4 * day), reason: 'refused' }, novie: null } });
    await open(); await shot('7-ended');
    await set({ accounts: { his: { ...on1, state: 'unknown', last: 'connected', checkedAt: ago(3600000) } } });
    await open(); await shot('8-unknown');
    await set({ accounts: { his: { ...on1, rights: ['read', 'modify'] } } });
    await open();
    check((await card.getAttribute('data-mail-state')) === 'other_rights' && await p.locator('[data-mail-disconnect]').isVisible(), `${name}: other rights than planned are said, with Disconnect beside it`);
    await shot('8b-other-rights');
    await set({ silent: true });
    await p.goto('about:blank'); await p.goto(`${base}/${place}`); await p.locator('[data-mail-failed]').waitFor({ timeout: 20000 }); await shot('9-no-answer');
    await set({ silent: false, connect: 'service', accounts: { his: { state: 'none' } } });
    await p.locator('[data-mail-retry]').click(); await p.locator('[data-mail-connect]').click(); await p.locator('[data-mail-note="service"]').waitFor();
    await set({ connect: 'ok' });

    const heard = new Set();
    for (const [i, r] of RESULTS.entries()) {
      await set({ accounts: { his: { state: 'none' } } });
      await open();
      await p.locator('[data-mail-connect]').click();
      await p.waitForURL(/^https:\/\/accounts\.google\.com\//);
      await p.locator(`#r${i + 1}`).click();
      await p.locator('[data-mail-note]').first().waitFor({ timeout: 20000 });
      const words = await said();
      check(p.url() === `${base}/${place}` && words.length > 20 && !/made-up|undefined|settings\./.test(words), `${name} ${r}: ${words}`);
      heard.add(words);
      if (['other_account', 'not_here'].includes(r)) { await p.waitForTimeout(400); await shot(`10-${r}`); }
    }
    check(heard.size === 9, `${name}: nine sentences, the unknown word reads as "failed" (${heard.size})`);

    if (name === '1280') {
      // Coming back where nobody is signed in: the sign-in page first, then what Google's page answered.
      await ctx.request.post(`${base}/api/auth/logout`, { data: {} });
      await p.goto('about:blank');
      await p.goto(`${base}/api/mail/google/back?result=not_here`);
      await p.locator('input[type="password"]').first().waitFor({ timeout: 20000 });
      check(p.url() === `${base}/#/settings/accounts-ai#mail`, 'signed out: the result is out of the address on the sign-in page too');
      check((await p.locator('[data-mail-note]').count()) === 0, 'signed out: nothing of it on the sign-in page');
      await signIn(); await p.reload();
      await p.locator('[data-mail-note="all"]').waitFor({ timeout: 20000 });
      check(true, 'signed in again: it is said then');
      // Somebody else signs in after it: nothing of it is left.
      await ctx.request.post(`${base}/api/auth/logout`, { data: {} });
      await p.goto('about:blank'); await p.goto(`${base}/#/chat`);
      await p.evaluate(() => sessionStorage.setItem('noevia.v2.mail.return', JSON.stringify({ by: 'u-qa', id: 'his', result: 'cancelled', at: Date.now() })));
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-member', password: 'qa-v2-password' } });
      await p.reload(); await p.locator('#root > *').first().waitFor(); await p.waitForTimeout(1500);
      check((await p.evaluate(() => sessionStorage.getItem('noevia.v2.mail.return'))) === null, 'another account: the word that came back is gone');
    }
    if (phone) {
      await p.goto('about:blank'); await p.goto(`${base}/#/settings`);
      const box = p.locator('[data-settings-search]');
      await box.waitFor({ timeout: 20000 });
      for (const word of ['Gmail', 'google', german ? 'Postfach' : 'inbox']) {
        await box.fill(word);
        check(await p.locator('[data-settings-group-btn="accounts-ai"]').isVisible(), `${name}: "${word}" finds it`);
      }
      await box.fill('gmail'); await box.press('Enter');
      await card.waitFor({ timeout: 20000 });
      check(true, `${name}: and Enter opens it`);
    }
    const foreign = outside.filter((u) => !u.startsWith('https://accounts.google.com/made-up-for-qa'));
    check(foreign.length === 0, `${name}: nothing else is asked for outside ${foreign.join(' ')}`);
    check(errors.length === 0, `${name}: no page errors ${errors.join(' | ')}`);
  } catch (e) {
    check(false, `${name}: ${String(e.stack || e).split('\n').slice(0, 6).join(' | ')}`);
  } finally { await ctx.close(); server.kill(); }
}

(async () => {
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const wide = { viewport: { width: 1280, height: 800 } };
  const phone = (width, height) => ({ viewport: { width, height }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  try {
    await Promise.all([
      run(browser, '1280', wide), run(browser, '1280-dark', { ...wide, theme: 'dark' }),
      run(browser, '393', phone(393, 852)), run(browser, '393-dark', { ...phone(393, 852), theme: 'dark' }),
      run(browser, '320-de', { ...phone(320, 640), locale: 'de-DE' }), run(browser, '320-de-dark', { ...phone(320, 640), locale: 'de-DE', theme: 'dark' }),
      run(browser, 'off-1280', { ...wide, on: false }), run(browser, 'off-393', { ...phone(393, 852), on: false }),
    ]);
  } finally { await browser.close(); }
  console.log(failed ? `FAILED ${failed}` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
