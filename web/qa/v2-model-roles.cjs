#!/usr/bin/env node
// Browser check: the model picker's Roles group (a free chat, QA_PER_CHAT_MODEL=1): Fast and Smart rows (the roles that hold an installed model) above the models, with the
// model's name below; picking a role sends `role` with the model, picking the same model plain or Auto sends none; the group is not drawn without roles. Desktop and phone,
// light and dark.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
let PORT = Number(process.env.QA_PORT || 31897);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let BASE = `http://127.0.0.1:${PORT}`;
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
const SIZES = { desktop: { viewport: { width: 1280, height: 800 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => {
  // QA_SHOTS_STDOUT=1 prints the main shots as base64 lines ("SHOT <name> <base64 png>") for a run whose files cannot be fetched afterwards.
  if (process.env.QA_SHOTS_STDOUT === '1' && /^roles-/.test(name)) {
    const buf = await p.screenshot({ fullPage: false });
    console.log(`SHOT ${name} ${buf.toString('base64')}`);
  }
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub(env) {
  PORT = await freePort();
  BASE = `http://127.0.0.1:${PORT}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, ...env }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return child; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}
const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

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

async function open(browser, size, scheme, hash, extra = {}) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme, ...extra });
  const p = await ctx.newPage();
  const seen = { errors: [] };
  p.on('pageerror', (e) => seen.errors.push(e.message));
  await p.goto(BASE + '/#/chat');
  await p.waitForTimeout(600);
  await signIn(p);
  if (hash !== '#/chat') await p.goto(BASE + '/' + hash);
  await p.waitForTimeout(800);
  return { ctx, p, seen };
}
const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);



const chip = (p) => p.locator('button[aria-label^="Model "]').first();
async function sendText(p, text) {
  await p.locator('textarea[aria-label="Message"]').fill(text);
  await p.locator('button[aria-label="Send"]').click();
  await p.locator('text=/\\[routing=[^\\]]*\\]/').first().waitFor({ state: 'visible', timeout: 20000 }).catch(() => undefined);
}

async function walk(browser, size, scheme) {
  const at = `${size} ${scheme}`;
  const { ctx, p, seen } = await open(browser, size, scheme, '#/chat');
  await chip(p).click();
  await p.locator('[data-model-roles]').waitFor({ state: 'visible', timeout: 20000 });
  const ids = await p.locator('[data-model-role]').evaluateAll((els) => els.map((e) => e.getAttribute('data-model-role')));
  check(JSON.stringify(ids) === JSON.stringify(['fast', 'smart']), `${at}: Fast and Smart rows (${ids.join(',')})`);
  const first = await p.locator('[data-model-role="fast"]').innerText();
  check(/Fast/.test(first) && first.split('\n').length >= 2, `${at}: the role row has the model's name below (${first.replace(/\n/g, ' | ')})`);
  const order = await p.locator('[role="menu"] [role="menuitemradio"]').evaluateAll((els) => els.slice(0, 3).map((e) => e.getAttribute('data-model-role') || 'row'));
  check(order[0] === 'row' && order[1] === 'fast' && order[2] === 'smart', `${at}: Auto, then the roles (${order.join(',')})`);
  check(await overflow(p) <= 0, `${at}: no sideways scroll`);
  await shot(p, `roles-${size}-${scheme}`);
  await p.locator('[data-model-role="fast"]').click();
  await sendText(p, 'hello');
  const said = await p.locator('text=/\\[routing=[^\\]]*\\]/').first().innerText().catch(() => '');
  check(/routing=manual model=Synthetic-Flash role=fast\]/.test(said), `${at}: a role pick sends the model and the role (${said.slice(-60)})`);
  check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join('; ')})`);
  await ctx.close();
}

async function plain(browser) {
  const { ctx, p } = await open(browser, 'desktop', 'light', '#/chat');
  await chip(p).click();
  await p.locator('[data-model-roles]').waitFor({ state: 'visible', timeout: 20000 });
  await p.locator('[role="menu"] [role="menuitemradio"]:not([data-model-role])').filter({ hasText: 'Synthetic-Flash' }).first().click();
  await sendText(p, 'plain pick');
  const said = await p.locator('text=/\\[routing=[^\\]]*\\]/').first().innerText().catch(() => '');
  check(/routing=manual model=Synthetic-Flash\]/.test(said) && !/role=/.test(said), `a plain pick of the same model sends no role (${said.slice(-50)})`);
  await ctx.close();
  const b = await open(browser, 'desktop', 'dark', '#/chat');
  await chip(b.p).click();
  await b.p.locator('[role="menu"] [role="menuitemradio"]').first().click();
  await sendText(b.p, 'auto pick');
  const said2 = await b.p.locator('text=/\\[routing=[^\\]]*\\]/').first().innerText().catch(() => '');
  check(!/role=/.test(said2), `Auto sends no role (${said2.slice(-40)})`);
  await b.ctx.close();
}

async function withStub(env, fn) {
  const server = await startStub({ QA_PER_CHAT_MODEL: '1', ...env });
  try { await fn(); } finally { await stopStub(server); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) { console.log(`FAIL: ${DIST} has no index.html: run npm run build first`); process.exit(1); }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await withStub({}, async () => {
      for (const size of ['desktop', 'phone']) for (const scheme of ['light', 'dark']) await walk(browser, size, scheme);
    });
    await withStub({}, async () => { await plain(browser); });
  } catch (e) { failed++; console.log(`FAIL: ${e.message}`); }
  finally { if (browser) await browser.close(); }
  console.log(failed ? `${failed} check(s) failed` : 'all checks passed');
  process.exit(failed ? 1 : 0);
})();
