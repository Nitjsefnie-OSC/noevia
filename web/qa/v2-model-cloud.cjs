#!/usr/bin/env node
// Browser check: the model picker's Cloud group (a free chat, QA_PER_CHAT_MODEL=1 + QA_AI_PANE=1): the connected row's chat model after the local ones with a note; a pick sends
// `provider:<row>/<model>`, the reply says brain context was off; no group while the providers pane is off. Desktop and phone,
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
  if (process.env.QA_SHOTS_STDOUT === '1' && /^cloud-/.test(name)) {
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
  await p.locator('[data-model-cloud]').waitFor({ state: 'visible', timeout: 20000 });
  const ids = await p.locator('[data-model-cloud-row]').evaluateAll((els) => els.map((e) => e.getAttribute('data-model-cloud-row')));
  check(ids.length === 1 && ids[0] === 'provider:qa-prov/qa-cloud-chat', `${at}: the connected row's chat model is listed (${ids.join(',')})`);
  const note = await p.locator('[data-cloud-note]').innerText();
  check(/outside service/.test(note), `${at}: the note says it leaves this machine (${note})`);
  const text = await p.locator('[data-model-cloud-row]').innerText();
  check(/qa-cloud-chat/.test(text) && /QA OpenAI/.test(text), `${at}: model name and provider (${text.replace(/\n/g, ' | ')})`);
  check(await overflow(p) <= 0, `${at}: no sideways scroll`);
  await p.locator('[data-model-cloud]').scrollIntoViewIfNeeded();
  await shot(p, `cloud-${size}-${scheme}`);
  await p.locator('[data-model-cloud-row]').click();
  await sendText(p, 'hello');
  const said = await p.locator('text=/\\[routing=[^\\]]*\\]/').first().innerText().catch(() => '');
  check(/routing=manual model=provider:qa-prov\/qa-cloud-chat\]/.test(said) && !/role=/.test(said), `${at}: the pick sends the combined id (${said.slice(-70)})`);
  const brain = await p.locator('text=/Brain context was off/').count();
  check(brain > 0, `${at}: the reply says brain context was off`);
  check((await chip(p).innerText()).includes('qa-cloud-chat'), `${at}: the chip shows the model name`);
  check(seen.errors.length === 0, `${at}: no page errors (${seen.errors.join('; ')})`);
  await ctx.close();
}

async function dormant(browser) {
  const { ctx, p } = await open(browser, 'desktop', 'light', '#/chat');
  await chip(p).click();
  await p.locator('[role="menu"] [role="menuitemradio"]').first().waitFor({ state: 'visible', timeout: 20000 });
  check((await p.locator('[data-model-cloud]').count()) === 0, 'providers pane off: no Cloud group');
  await ctx.close();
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
    await withStub({ QA_AI_PANE: '1' }, async () => {
      for (const size of ['desktop', 'phone']) for (const scheme of ['light', 'dark']) await walk(browser, size, scheme);
    });
    await withStub({}, async () => { await dormant(browser); });
  } catch (e) { failed++; console.log(`FAIL: ${e.message}`); }
  finally { if (browser) await browser.close(); }
  console.log(failed ? `${failed} check(s) failed` : 'all checks passed');
  process.exit(failed ? 1 : 0);
})();
