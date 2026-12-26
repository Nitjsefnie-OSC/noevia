#!/usr/bin/env node
// Browser proof for #4581, #4638 and #4639: one chat open in two tabs of a computer, then on a computer and a phone. Both write without having seen what the
// other did. Afterwards every message and every answer is stored once, each answer under its question, and both pages show that after a reload.
// The stub runs with QA_CONFLICTS=1 (a save from an older revision is refused). Its replies name the message they answer. Synthetic data only.
//   npm run build && QA_SHOTS=<dir> node qa/v2-two-tabs-4678.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); console.log(`SHOT: ${name}.png`); };

async function waitUp() {
  for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ } await wait(100); }
  throw new Error('stub server did not start');
}
async function signIn(p) {
  await p.goto(`${BASE}/ui-v2.html`);
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 15000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 }); }
}

const box = (p) => p.locator('textarea[aria-label="Message"]:visible');
const press = (p, loc) => (p.phone ? loc.tap() : loc.click());
const idle = (p) => p.waitForFunction(() => !document.querySelector('button[aria-label="Stop generating"]'), null, { timeout: 20000 });
const users = (p) => p.locator('[data-role="user"]').count();
async function send(p, text) {
  const before = await users(p);
  await box(p).fill(text);
  await press(p, p.locator('button[aria-label="Send"]:not([disabled]):visible'));
  await p.waitForFunction((n) => document.querySelectorAll('[data-role="user"]').length > n, before, { timeout: 15000 });
  await p.locator('[data-role="assistant"]', { hasText: `to: ${text}` }).last().waitFor({ state: 'visible', timeout: 20000 });
  await idle(p);
}
async function newChat(p) {
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await box(p).waitFor({ state: 'visible', timeout: 15000 });
  const trigger = p.locator('[data-mode-trigger="codeTask"]:visible');
  if (await trigger.count()) { await press(p, trigger.first()); await press(p, p.getByRole('menuitem', { name: 'Chat' })); }
  const radio = p.locator('[role="radio"][data-mode="chat"][aria-checked="false"]:visible');
  if (await radio.count()) await press(p, radio.first());
  await send(p, 'QA one');
  await send(p, 'QA two');
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  return decodeURIComponent(new URL(p.url()).hash.replace(/^#\/chat\//, ''));
}
async function open(p, id) {
  await p.goto(`${BASE}/ui-v2.html#/chat/${encodeURIComponent(id)}`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.locator('[data-role="assistant"]').last().waitFor({ state: 'visible', timeout: 15000 });
}
const button = (p, name, nth = 'last') => p.locator(`button[aria-label="${name}"]:not([disabled])`)[nth]();
async function regenerate(p) { await button(p, 'Regenerate').click({ force: true }); await wait(300); await idle(p); }
async function step(p, name) { await button(p, name, 'first').click({ force: true }); await wait(150); }
async function edit(p, from, to) {
  await p.locator('[data-role="user"]', { hasText: from }).first().locator('button[aria-label="Edit and re-run"]').click({ force: true });
  const field = p.locator('textarea[aria-label="Edit message"]');
  await field.fill(to);
  await field.press('Control+Enter');
  await p.locator('[data-role="assistant"]', { hasText: `to: ${to}` }).last().waitFor({ state: 'visible', timeout: 20000 });
  await idle(p);
}

/** The stored chat once nothing more is saved. */
async function stored(id) {
  let last = '';
  for (let calm = 0; calm < 4;) {
    const now = await (await fetch(`${BASE}/api/chats/${id}/history`)).text();
    calm = now === last ? calm + 1 : 0; last = now;
    await wait(250);
  }
  return JSON.parse(last).history;
}
/** Every question of a chat with its answers, each version once. */
function turns(list, out = []) {
  let turn = null;
  list.forEach((e) => {
    if (e.role === 'assistant') { if (e.content && turn && !turn.answers.includes(e.content)) turn.answers.push(e.content); else if (!turn) out.push({ text: null, answers: [e.content] }); return; }
    turn = { text: e.content, answers: (e.answers || []).filter(Boolean).map((v) => v.content).filter(Boolean) };
    out.push(turn);
    (e.branches || []).forEach((b, n) => { if (b && n !== (e.branch || 0)) turns([{ role: 'user', content: b.content, answers: b.answers }, ...(b.tail || [])], out); });
  });
  return out;
}
async function verify(name, id, pages, written, answers) {
  const list = await stored(id);
  const all = turns(list);
  const texts = all.map((t) => t.text).sort();
  check(JSON.stringify(texts) === JSON.stringify([...written].sort()), `${name}: every message is stored once (${texts.join(' | ')})`);
  const got = all.flatMap((t) => t.answers);
  check(new Set(got).size === got.length && got.length === answers, `${name}: ${answers} answers, each stored once (${got.length})`);
  const wrong = all.flatMap((t) => t.answers.filter((a) => !a.endsWith(`to: ${t.text}`)).map((a) => `"${a}" under "${t.text}"`));
  check(!wrong.length, `${name}: each answer stands under its question ${wrong.join('; ')}`);
  const shownPath = list.filter((e) => e.role === 'user').map((e) => e.content);
  for (const p of pages) {
    await open(p, id);
    const seen = [];
    for (const el of await p.locator('[data-role="user"]').all()) { const t = await el.innerText(); seen.push([...shownPath].sort((x, y) => y.length - x.length).find((x) => t.includes(x)) ?? t); }
    check(JSON.stringify(seen) === JSON.stringify(shownPath), `${name}: ${p.label} shows the chat as stored (${seen.join(' | ')})`);
  }
}

async function run(browser, pair) {
  const first = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'light' });
  const a = await first.newPage(); a.label = 'the first tab';
  await signIn(a);
  let b;
  if (pair === 'phone') {
    const other = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' });
    b = await other.newPage(); b.phone = true; b.label = 'the phone'; await signIn(b);
  } else { b = await first.newPage(); b.label = 'the second tab'; }
  for (const p of [a, b]) p.on('pageerror', (e) => check(false, `${pair}: page error in ${p.label}: ${e.message}`));
  const both = async (name, act, written, answers, prepare = async () => {}) => {
    try {
      const id = await newChat(a);
      await prepare(id);
      await open(b, id);
      await act();
      await shot(a, `4678-${pair}-${name.replace(/\W+/g, '-')}-a`); await shot(b, `4678-${pair}-${name.replace(/\W+/g, '-')}-b`);
      await verify(`${pair}, ${name}`, id, [a, b], written, answers);
    } catch (e) { check(false, `${pair}, ${name}: ${String(e.message).split('\n')[0]}`); await shot(a, `4678-error-a`); await shot(b, `4678-error-b`); }
  };
  await both('both send at once', () => Promise.all([send(a, 'QA from a'), send(b, 'QA from b')]), ['QA one', 'QA two', 'QA from a', 'QA from b'], 4);
  await both('the same text at once', () => Promise.all([send(a, 'ok'), send(b, 'ok')]), ['QA one', 'QA two', 'ok', 'ok'], 4);
  await both('one answers anew, the other writes on twice', async () => { await regenerate(a); await send(b, 'QA late one'); await send(b, 'QA late two'); }, ['QA one', 'QA two', 'QA late one', 'QA late two'], 5);
  await both('one switches answers, the other writes', async () => { await regenerate(a); await send(b, 'QA meanwhile'); await step(a, 'Previous answer'); await step(a, 'Next answer'); await step(a, 'Previous answer'); }, ['QA one', 'QA two', 'QA meanwhile'], 4);
  await both('one edits the first message, the other writes', async () => { await edit(a, 'QA one', 'QA one changed'); await send(b, 'QA on the old one'); await send(a, 'QA on the new one'); }, ['QA one', 'QA two', 'QA one changed', 'QA on the old one', 'QA on the new one'], 5);
  await both('both edit the last message', async () => { await edit(a, 'QA two', 'QA two by a'); await edit(b, 'QA two', 'QA two by b'); }, ['QA one', 'QA two', 'QA two by a', 'QA two by b'], 4);
  // A chat that was copied together: every message has the same mark and time. Saving must not double anything, not even in one page.
  const twins = async (id) => {
    const now = await (await fetch(`${BASE}/api/chats/${id}/history`)).json();
    const history = now.history.map((e) => (e.role === 'user' ? { ...e, mid: 'same', at: 1700000000000 } : e));
    await fetch(`${BASE}/api/chats/${id}/history`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ history, baseRevision: now.revision }) });
    await open(a, id);
  };
  await both('every message has the same mark', async () => { await send(a, 'QA three'); await send(a, 'QA four'); await send(b, 'QA five'); }, ['QA one', 'QA two', 'QA three', 'QA four', 'QA five'], 5, twins);
  await browser.contexts().reduce((p, c) => p.then(() => c.close()), Promise.resolve());
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}: run npm run build first`); process.exit(1); }
  let browser, server;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const pair of ['two tabs', 'phone']) {
      server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CONFLICTS: '1' }, stdio: 'ignore' });
      await waitUp();
      await run(browser, pair);
      server.kill(); await new Promise((r) => server.once('exit', r)); server = null;
    }
  } catch (e) { check(false, `run: ${e.stack || e.message}`); } finally { if (browser) await browser.close(); server?.kill(); }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
