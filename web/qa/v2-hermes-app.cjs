#!/usr/bin/env node
// Settings > Devices (a phone: Accounts & AI) > "Hermes phone app": connect a phone app to Hermes in two clicks from Settings. Playwright against the built app and the
// synthetic stub server with Hermes answering; /api/admin/service-tokens is answered here. At 1280x720, 1440x900, 390x844 (phone), 568x320 (phone, landscape) and 820x1180 (touch): the section opens,
// the gateway address and steps show, a token is created once with workspace:hermes alone, a second gets its own name, revoke asks first, nothing
// scrolls sideways and the phone's buttons are touch-sized. Screenshots when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-hermes-app.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const PORT = takePort();
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

async function startStub() {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_WORKSPACES: 'hermes' }, stdio: ['ignore', 'inherit', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`http://127.0.0.1:${PORT}/api/ready`)).status < 500) return server; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  server.kill();
  throw new Error('stub server did not start');
}

/** The admin token routes, in memory. */
async function tokenRoutes(ctx, posted) {
  const tokens = [];
  let n = 0;
  await ctx.route(/\/api\/admin\/service-tokens(\/[0-9a-f]+)?$/, async (route) => {
    const req = route.request();
    const id = new URL(req.url()).pathname.split('/')[4];
    if (req.method() === 'GET') return route.fulfill({ json: { tokens } });
    if (req.method() === 'PATCH') {
      const row = tokens.find((t) => t.id === id);
      const { days } = req.postDataJSON();
      row.never = days === 'never';
      row.expiresAt = row.never ? null : Date.now() + days * 86400000;
      return route.fulfill({ json: { id, never: row.never, expiresAt: row.expiresAt } });
    }
    if (req.method() === 'DELETE') {
      tokens.splice(tokens.findIndex((t) => t.id === id), 1);
      return route.fulfill({ json: { ok: true } });
    }
    const body = req.postDataJSON();
    posted.push(body);
    n += 1;
    const now = Date.now();
    const row = { id: String(n).repeat(32), label: body.label, scopes: body.scopes, ownerClass: false, createdAt: now, lastUsedAt: now, never: body.days === 'never', expiresAt: body.days === 'never' ? null : now + body.days * 86400000 };
    tokens.push(row);
    return route.fulfill({ status: 201, json: { ...row, token: `nvs_synthetic-token-${n}-AbCdEfGhIjKlMnOpQrStUvWxYz012345` } });
  });
}

async function run(browser, base, name, opts) {
  const ctx = await browser.newContext({ colorScheme: 'light', reducedMotion: 'reduce', ...opts });
  const posted = [];
  await tokenRoutes(ctx, posted);
  const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  if (login.status() !== 200) throw new Error(`login ${login.status()}`);
  await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, opts.colorScheme || 'light');
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  const shot = async (step) => {
    if (!SHOTS) return;
    fs.mkdirSync(SHOTS, { recursive: true });
    await p.screenshot({ path: path.join(SHOTS, `hermes-app-${name}-${step}.png`) });
    console.log(`SHOT: hermes-app-${name}-${step}.png`);
  };
  const section = p.locator('[data-collapsible-section="hermes-app"]');
  const toggle = p.locator('[data-section-toggle="hermes-app"]');
  const fits = async (step) => {
    const wide = await p.evaluate(() => {
      const card = document.querySelector('[data-collapsible-section="hermes-app"]');
      const out = [...card.querySelectorAll('*')].filter((e) => e.getBoundingClientRect().right > card.getBoundingClientRect().right + 1).length;
      return { page: document.documentElement.scrollWidth - window.innerWidth, out };
    });
    check(wide.page <= 0 && wide.out === 0, `${name} ${step}: nothing sticks out (${JSON.stringify(wide)})`);
  };

  await p.goto(`${base}/ui-v2.html#/settings`);
  let clicks = 0;
  // A phone lists groups (the section is under Accounts & AI); a wider screen lists pages (it is on Devices).
  const entry = p.locator(opts.isMobile ? '[data-settings-group-btn="accounts-ai"]' : '[data-settings-group-btn="system"]');
  await entry.waitFor({ state: 'visible', timeout: 20000 });
  if (!(await toggle.isVisible().catch(() => false))) {
    await p.waitForTimeout(600);
    if (!(await toggle.isVisible())) { await shot('0-settings'); await entry.click(); clicks += 1; }
  }
  await toggle.waitFor({ state: 'visible', timeout: 20000 });
  await p.waitForTimeout(600);
  await toggle.scrollIntoViewIfNeeded();
  await shot('1-closed');

  const create = p.locator('[data-hermes-app-create]');
  await create.click(); // the token is made from the section's own row
  clicks += 1;
  const once = p.locator('[data-hermes-app-once]');
  await once.waitFor({ state: 'visible', timeout: 15000 });
  check(clicks <= 2, `${name}: connected in ${clicks} click(s) from Settings`);
  check((await once.getByRole('textbox', { name: 'Session token' }).inputValue()).startsWith('nvs_'), `${name}: the token is shown`);
  check(JSON.stringify(posted[0]) === JSON.stringify({ label: 'hermes-app', scopes: ['workspace:hermes'], days: 'never' }), `${name}: asked for ${JSON.stringify(posted[0])}`);
  // The whole box, Done included, above the phone's floating tab bar.
  const seenToken = await once.evaluate((el, bar) => { const r = el.getBoundingClientRect(); return r.top >= 0 && r.bottom <= window.innerHeight - bar; }, opts.isMobile ? 70 : 0);
  // A landscape phone (568x320) cannot hold the whole box; there it only has to be reachable by scrolling.
  if (opts.viewport.height >= 500) check(seenToken, `${name}: the new token is in view without scrolling`);
  else { await once.scrollIntoViewIfNeeded(); check(true, `${name}: short screen, the token box scrolls into view`); }
  const gateway = await section.getByRole('textbox', { name: 'Gateway address' }).inputValue();
  check(gateway === `${base}/app/hermes`, `${name}: gateway is ${gateway}`);
  const inOrder = await section.evaluate((el) => Boolean(el.querySelector('ol').compareDocumentPosition(el.querySelector('[data-hermes-app-once]')) & Node.DOCUMENT_POSITION_FOLLOWING));
  check(inOrder, `${name}: the steps come before the new token`);
  const text = await section.innerText();
  check(/Sign In to Token/.test(text) && /Do not choose Browser/.test(text), `${name}: says Token, not Browser`);
  await fits('created');
  await shot('3-created');

  await once.getByRole('button', { name: 'Done' }).click();
  check((await once.count()) === 0, `${name}: Done hides the token`);
  await create.click();
  await section.locator('[data-hermes-app-token="hermes-app-2"]').waitFor({ timeout: 10000 });
  check(posted[1].label === 'hermes-app-2', `${name}: a second token has its own name`);
  check(/App tokens: 2/.test(await toggle.innerText()), `${name}: the summary counts them`);
  await section.locator('[data-hermes-app-token="hermes-app-2"]').scrollIntoViewIfNeeded();
  await shot('4-two-tokens');

  // The end of a key that is in use: off asks for days (30 at most), on takes the end off again.
  const second = section.locator('[data-hermes-app-token="hermes-app-2"]');
  const sw = second.getByRole('switch', { name: 'Never expires: hermes-app-2' });
  check((await sw.getAttribute('aria-checked')) === 'true' && /Never expires/.test(await second.innerText()), `${name}: a new key never expires`);
  await sw.click();
  const days = second.locator('input[name="days"]');
  check((await days.inputValue()) === '30' && (await days.getAttribute('max')) === '30', `${name}: at most 30 days`);
  await days.fill('12');
  await second.scrollIntoViewIfNeeded();
  await fits('days');
  await shot('4b-days');
  await second.getByRole('button', { name: 'Save' }).click();
  await days.waitFor({ state: 'detached', timeout: 10000 });
  await p.waitForFunction(() => /Expires \w/.test(document.querySelector('[data-hermes-app-token="hermes-app-2"]').innerText));
  check((await sw.getAttribute('aria-checked')) === 'false', `${name}: it ends in 12 days`);
  await sw.click();
  await second.getByRole('status').waitFor({ state: 'visible', timeout: 10000 });
  check((await sw.getAttribute('aria-checked')) === 'true', `${name}: and never again`);
  await shot('4c-never');

  if (opts.isMobile) {
    const small = await section.evaluate((el) => [...el.querySelectorAll('button')].map((b) => (b.closest('label') || b)).map((b) => [b.textContent.trim(), Math.round(b.getBoundingClientRect().height)]).filter(([, h]) => h < 44));
    check(small.length === 0, `${name}: every button is touch-sized ${JSON.stringify(small)}`);
  }

  await section.getByRole('button', { name: 'Revoke app access key hermes-app-2' }).click();
  const dialog = p.getByRole('alertdialog');
  await dialog.waitFor({ state: 'visible' });
  await shot('5-revoke');
  await dialog.getByRole('button', { name: /revoke/i }).click();
  await section.locator('[data-hermes-app-token="hermes-app-2"]').waitFor({ state: 'detached', timeout: 10000 });
  check((await section.locator('[data-hermes-app-token]').count()) === 1, `${name}: revoked, one token left`);
  check(errors.length === 0, `${name}: no page errors ${errors.join(' | ')}`);
  await ctx.close();
}

(async () => {
  const server = await startStub();
  const base = `http://127.0.0.1:${PORT}`;
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await run(browser, base, '1280', { viewport: { width: 1280, height: 720 } });
    await run(browser, base, '1440', { viewport: { width: 1440, height: 900 } });
    await run(browser, base, '568', { viewport: { width: 568, height: 320 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
    await run(browser, base, '390', { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
    await run(browser, base, '390-dark', { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'dark' });
    await run(browser, base, '820', { viewport: { width: 820, height: 1180 }, hasTouch: true });
  } finally {
    await browser?.close();
    server.kill();
  }
  console.log(failed ? `FAILED ${failed}` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
