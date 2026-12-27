#!/usr/bin/env node
// What signed-in accounts give (owner, Dec 24), in a real browser with made-up accounts: the cards in Settings, the old ChatGPT connection's line with its
// projects, and the picker, on a phone (390) and a computer (1440), dark and light. QA_SHOTS=<dir> keeps the pictures.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

const signedIn = (email, over = {}) => ({ state: 'signed_in', email, checkedAt: Date.now(), ...over });
// The server's own numbers (noevia#4663): four names, twelve, and none yet for Gemini. The names are made up.
const NAMES = {
  claude: [{ id: 'synth-large', name: 'Synth Large' }, { id: 'synth-middle', name: 'Synth Middle' }, { id: 'synth-small', name: 'Synth Small' }, { id: 'synth-tale', name: 'Synth Tale' }],
  codex: ['one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'ten', 'eleven', 'twelve'].map((n) => ({ id: `synth-${n}`, name: `Synth ${n[0].toUpperCase()}${n.slice(1)}` })),
  agy: null,
};
const OK = { ok: true, reason: null };
const USES = { claude: { chat: OK, code: { ok: false, reason: 'not_installed' } }, codex: { chat: OK, code: { ok: false, reason: 'cannot_pin' } }, agy: { chat: OK, code: { ok: false, reason: 'not_installed' } } };
const accounts = (models, uses = {}) => Object.fromEntries(['claude', 'agy', 'codex'].map((c) => [c, signedIn('q…@example.invalid', { ...(models ? { models: NAMES[c], uses: USES[c] } : {}), ...(uses[c] ? { uses: uses[c] } : {}) })]));
const ALL = ['claude-cli', 'codex-cli', 'gemini-cli'];
const HARNESS = [{ id: 'claude-code', label: 'Claude Code', available: false, reason: 'not_installed', authModes: ['cli_login'], signedIn: true, localEndpoint: true, version: '' }];
const NOW = { accounts: accounts(false), rows: ALL, old: true, harnesses: HARNESS };
const NAMED = { accounts: accounts(true), rows: ALL, old: true, harnesses: HARNESS.map((h) => ({ ...h, available: true, reason: null })) };
const NONE = { accounts: accounts(false, { claude: { chat: { ok: false, reason: 'turns_off' } }, agy: { chat: { ok: false, reason: 'runner_old' } } }), rows: ['codex-cli'], old: false, harnesses: HARNESS };

async function startStub() {
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_PER_CHAT_MODEL: '1', QA_AI_PANE: '1', QA_CLI_RUNNER: '1', QA_HARNESSES: '1' }, stdio: 'ignore' });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* wait */ }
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
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(500); }
}

async function run(browser, { width, height, scheme }) {
  const { child, base } = await startStub();
  const phone = width < 768;
  const tag = `${phone ? 'phone' : 'computer'}-${scheme}`;
  const ctx = await browser.newContext({ viewport: { width, height }, colorScheme: scheme, hasTouch: phone, isMobile: phone, reducedMotion: 'reduce' });
  const p = await ctx.newPage();
  p.on('pageerror', (e) => check(false, `${tag}: page error ${e.message}`));
  if (scheme === 'light') await p.addInitScript(() => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify('light')); } catch { /* none */ } });
  const shot = async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}-${tag}.png`) }); } };
  const post = (url, body) => p.evaluate(async ([u, b]) => (await fetch(u, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(b) })).status, [url, body]);
  const fits = async (what) => check(await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth) <= 0, `${tag}: ${what}: nothing runs off the side`);
  const touch = async (sel, what) => { if (phone) { const low = await p.locator(sel).evaluateAll((els) => els.filter((e) => e.getClientRects().length).map((e) => Math.round(e.getBoundingClientRect().height)).filter((h) => h < 44)); check(low.length === 0, `${tag}: ${what}: 44 px to touch (${low.join(',') || 'all'})`); } };
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  /** The accounts page afresh, with one account's card in view. */
  const card = async (state, cli) => {
    await post('/api/qa-sign-ins', state);
    await p.goto(`${base}/ui-v2.html#/settings/${phone ? 'accounts-ai' : 'providers'}`);
    await p.reload({ waitUntil: 'domcontentloaded' });
    if (!phone) { const r = p.locator(`[data-pm-row="cli:${cli}"] button`).first(); await r.waitFor({ timeout: 15000 }); await r.click(); }
    const c = p.locator(`[data-cli-card="${cli}"]`);
    await c.locator('[data-cli-gives]:not([data-cli-gives="checking"])').waitFor({ timeout: 15000 });
    await c.scrollIntoViewIfNeeded();
    return c;
  };
  const words = async (loc) => (await loc.innerText()).replace(/\s+/g, ' ').trim();
  const openPicker = async () => {
    await p.goto(`${base}/ui-v2.html#/chat`);
    await p.reload({ waitUntil: 'domcontentloaded' });
    const b = p.locator('button[aria-label^="Model "]').first();
    await b.waitFor({ timeout: 15000 });
    await p.waitForTimeout(500);
    await tap(b);
    await p.locator('[data-model-picker-list-scroll]').waitFor({ timeout: 8000 });
    await p.waitForTimeout(600);
  };

  await p.goto(`${base}/ui-v2.html#/chat`);
  await signIn(p);
  for (const name of ['Garden plan', 'Boat repairs', 'Reading list for the long winter evenings', 'Recipes', 'Letters']) { await post('/api/projects', { name }); await p.waitForTimeout(5); }
  const mine = await p.evaluate(async () => (await (await fetch('/api/workspace')).json()).projects.slice(-5).map((x) => x.id));
  const setOld = async () => { for (const [i, id] of mine.entries()) await post(`/api/projects/${id}/config`, { provider: 'qa-old-gpt', routing: 'manual', model: i === 3 ? 'synth-retired' : 'synth-one' }); };
  await setOld();

  // As it is on his server today: three accounts listed, no names yet, the old connection beside the new one.
  let c = await card(NOW, 'codex');
  check(await words(c.locator('[data-cli-gives]')) === 'Its standard model: in Chat', `${tag}: today: where, and no number`);
  await p.locator('[data-old-used]').waitFor();
  check(await words(p.locator('[data-old-used]')) === '5 projects use the old connection.', `${tag}: five projects named`);
  check(await p.locator('[data-old-project]').count() === 5 && await p.locator('[data-old-remove]').count() === 0, `${tag}: no Remove while projects use it`);
  check(/only the message you type now, not what was said before/.test(await words(p.locator('[data-old-loses]'))), `${tag}: what moving takes away is said above the button`);
  await p.locator('[data-old-move]').scrollIntoViewIfNeeded();
  await fits('the ChatGPT card today');
  await touch('[data-old-move], [data-cli-gives] button', 'the ChatGPT card');
  await shot('1-today-chatgpt');
  c = await card(NOW, 'claude');
  await tap(c.locator('[data-cli-gives] button'));
  check(/Not in Code\. This server uses a different coding assistant\./.test(await words(c)), `${tag}: today: why not in Code`);
  await shot('2-today-claude-open');

  // The default for cloud models points at the old one too: named beside the projects, with its own way out.
  c = await card({ ...NOW, cloudDefault: 'qa-old-gpt', routingMode: 'hybrid' }, 'codex');
  await p.locator('[data-old-clear]').waitFor({ timeout: 8000 });
  check(await words(p.locator('[data-old-used]')) === '5 projects and your default for cloud models use the old connection.', `${tag}: projects and default named together`);
  await p.locator('[data-old-clear]').scrollIntoViewIfNeeded();
  await touch('[data-old-clear], [data-old-move]', 'both ways');
  await fits('projects and default');
  await shot('14-default-and-projects');
  await tap(p.locator('[data-old-clear]'));
  await p.locator('[data-old-clear]').waitFor({ state: 'detached', timeout: 8000 });
  check(await words(p.locator('[data-old-used]')) === '5 projects use the old connection.', `${tag}: the default is cleared, the projects stay his`);

  // With the server's list of models.
  c = await card(NAMED, 'claude');
  check(await words(c.locator('[data-cli-gives]')) === '4 models: in Chat, in Code', `${tag}: the number and both places`);
  await tap(c.locator('[data-cli-gives] button'));
  check((await c.locator('[data-cli-models] li').allInnerTexts()).join('|') === 'Synth Large|Synth Middle|Synth Small|Synth Tale', `${tag}: names on a press`);
  check(/Claude, its standard model Claude Code lists these models\. Your plan decides which of them answer\. Synth Large/.test(await words(c)), `${tag}: the standard model first, then the program's own list`);
  await shot('3-named-claude-open');
  c = await card(NAMED, 'codex');
  await p.locator('[data-old-project]').first().waitFor();
  check(await p.locator('[data-old-move]').isDisabled(), `${tag}: one model has no counterpart: he chooses first`);
  await p.locator('[data-old-chatgpt]').scrollIntoViewIfNeeded();
  await touch('[data-old-chatgpt] [data-slot="select-trigger"], [data-old-chatgpt] button[role="combobox"]', 'the choice of a new model');
  await fits('the choice of a new model');
  await shot('4-named-choose');
  await tap(p.locator('[data-old-chatgpt] button[role="combobox"]').first());
  await p.getByRole('option', { name: 'Synth Two' }).click();
  await tap(p.locator('[data-old-move]'));
  await p.locator('[data-old-remove]').waitFor({ timeout: 10000 });
  const after = await p.evaluate(async () => (await (await fetch('/api/workspace')).json()).projects.slice(-5).map((x) => `${x.provider}/${x.model}`));
  check(after.join(' ') === 'codex-cli/synth-one codex-cli/synth-one codex-cli/synth-one codex-cli/synth-two codex-cli/synth-one', `${tag}: each moved to its model (${after.join(' ')})`);
  await p.locator('[data-old-chatgpt]').scrollIntoViewIfNeeded();
  await shot('5-nothing-uses-it');
  await tap(p.locator('[data-old-remove]'));
  await p.locator('[data-old-remove-yes]').waitFor();
  await p.waitForTimeout(300);
  await shot('6-remove-question');
  await tap(p.locator('[data-old-remove-yes]'));
  await p.locator('[data-old-chatgpt]').waitFor({ state: 'detached', timeout: 8000 });
  check(true, `${tag}: the line is gone after his own yes`);

  // Signed in, gives nothing: the reason, a way to ask again, no green.
  c = await card(NONE, 'claude');
  check(/no models in chats yet\. This server has answers from accounts switched off\./.test(await words(c)), `${tag}: nothing, and the server's reason`);
  check(await c.locator('[data-status-dot]').getAttribute('data-status-dot') === 'warning', `${tag}: no green dot for an account nobody can use`);
  check(/Try again/.test(await words(c)), `${tag}: Try again`);
  await fits('an account that gives nothing');
  await shot('7-gives-nothing');

  // The picker.
  await post('/api/qa-sign-ins', NOW);
  await openPicker();
  const rows = async () => (await p.locator('[data-subscription-row] .font-medium').allInnerTexts()).join('|');
  check(await rows() === 'Claude, its standard model|ChatGPT, its standard model|Gemini, its standard model', `${tag}: picker today (${await rows()})`);
  check(await p.locator('[data-rail-item="qa-old-gpt"]').count() === 0 && await p.locator('[data-rail-item="codex-cli"]').count() === 1, `${tag}: ChatGPT once among the icons`);
  await shot('8-picker-today');
  const cut = await p.locator('[data-subscription-row] .font-medium').evaluateAll((els) => els.filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent));
  check(cut.length === 0, `${tag}: no name is cut (${cut.join('|')})`);
  await post('/api/qa-sign-ins', NAMED);
  await openPicker();
  const want = ['Claude, its standard model', ...NAMES.claude.map((m) => m.name), 'ChatGPT, its standard model', ...NAMES.codex.map((m) => m.name), 'Gemini, its standard model'].join('|');
  check(await rows() === want, `${tag}: the picker has the cards' models, each account's standard one first (${await rows()})`);
  check((await p.locator('[data-program-models]').evaluateAll((els) => els.map((e) => e.dataset.programModels))).join() === 'claude-cli,codex-cli', `${tag}: named as the program's list, once each`);
  await fits('the long list');
  await shot('9-picker-named');
  await p.locator('[data-program-models="codex-cli"]').scrollIntoViewIfNeeded();
  await shot('9b-picker-named-chatgpt');
  // A name the server refuses: its sentence, his words kept, another model and once more.
  await tap(p.locator('[data-model-cloud-row="cli:codex-cli/synth-two"]'));
  check(/Synth-Two/.test(await p.locator('button[aria-label^="Model "]').first().innerText()), `${tag}: the button names the model`);
  await post('/api/qa-sign-ins', { ...NAMED, accounts: { ...NAMED.accounts, codex: { ...NAMED.accounts.codex, models: NAMES.codex.filter((m) => m.id !== 'synth-two') } } });
  await p.locator('textarea').first().fill('Which stars are up tonight?');
  await p.locator('textarea').first().press('Enter');
  await p.getByRole('alert').filter({ hasText: "isn't available right now" }).waitFor({ timeout: 10000 });
  check(await p.getByText('Which stars are up tonight?').count() >= 1, `${tag}: refused with a sentence, his words are still there`);
  await shot('12-refused');
  await tap(p.locator('button[aria-label^="Model "]').first());
  await p.locator('[data-model-gone]').waitFor({ timeout: 8000 });
  check(/Synth-Two is not available here any more/.test(await words(p.locator('[data-model-gone]'))), `${tag}: the picker says which name is gone`);
  await tap(p.locator('[data-model-cloud-row="cli:codex-cli/synth-one"]'));
  await tap(p.getByRole('button', { name: 'Retry' }).first());
  await p.getByRole('alert').filter({ hasText: "isn't available right now" }).waitFor({ state: 'detached', timeout: 10000 });
  check(true, `${tag}: another model, once more, and it goes through`);
  await post('/api/qa-sign-ins', NONE);
  await openPicker();
  await p.locator('[data-model-unavailable="signin-none:claude-cli"]').scrollIntoViewIfNeeded();
  check(/no models in chats yet/.test(await words(p.locator('[data-model-unavailable="signin-none:claude-cli"]'))), `${tag}: picker says what the card says`);
  await shot('10-picker-gives-nothing');
  await post('/api/qa-sign-ins', { ...NOW, failProviders: true });
  await openPicker();
  check(await p.locator('[data-accounts-failed]').count() === 1, `${tag}: a failed request is said`);
  check(await p.locator('[data-model-unavailable^="signin-none"]').count() === 0, `${tag}: and nothing is claimed about an account then`);
  await touch('[data-accounts-failed] button', 'Try again');
  await shot('11-picker-failed');
  // Narrow phones, English and German: what he has to know before he picks is there whole.
  if (phone && scheme === 'dark') {
    await post('/api/qa-sign-ins', NAMED);
    const storageState = await ctx.storageState();
    // What the accounts see of a chat, with earlier messages switched off and on (signInHistory): the words have to be true for the state the server is in.
    for (const history of [false, true]) for (const w of [393, 320, 1280]) for (const locale of ['en-GB', 'de-DE']) {
      const narrow = w < 768;
      const state = `${w} ${locale} ${history ? 'history on' : 'history off'}`;
      const c2 = await browser.newContext({ viewport: { width: w, height: narrow ? 844 : 800 }, colorScheme: scheme, hasTouch: narrow, isMobile: narrow, reducedMotion: 'reduce', locale, storageState });
      const n = await c2.newPage();
      await n.route(/\/api\/features$/, async (q) => { const res = await q.fetch(); const v = await res.json(); v.flags = { ...v.flags, signInHistory: history }; await q.fulfill({ response: res, json: v }); });
      const press = (loc) => (narrow ? loc.tap() : loc.click());
      await n.goto(`${base}/ui-v2.html#/chat`);
      const b = n.locator('[data-control="model"] button').first();
      await b.waitFor({ timeout: 15000 });
      await n.waitForTimeout(700);
      await press(b);
      const note = n.locator('[data-accounts-note]');
      await note.waitFor({ timeout: 8000 });
      await n.waitForTimeout(500);
      const first = { 'en-GB': [/^Your accounts see only the message you type now\.$/, /^Your accounts see the message you type now and can see earlier questions your accounts answered in the same chat\.$/], 'de-DE': [/^Deine Konten sehen nur die Nachricht, die du jetzt schreibst\.$/, /^Deine Konten sehen die Nachricht, die du jetzt schreibst, und können frühere Fragen sehen/] }[locale][history ? 1 : 0];
      check(first.test((await note.innerText()).trim()), `${state}: what they see is in view without a press`);
      if (SHOTS) await n.screenshot({ path: path.join(SHOTS, `13-note-${history ? 'on' : 'off'}-${w}-${locale}-${scheme}-short.png`) });
      await press(note); await n.waitForTimeout(250);
      const rest = { 'en-GB': [/Earlier messages, files/, /Other answers, files/], 'de-DE': [/Frühere Nachrichten, Dateien/, /Andere Antworten, Dateien/] }[locale][history ? 1 : 0];
      check(rest.test(await note.innerText()), `${state}: the rest is there in its language`);
      const cut = await n.locator('[data-model-subscriptions]').evaluate((box) => [...box.querySelectorAll('p, span')].filter((e) => e.getClientRects().length && getComputedStyle(e).overflowX !== 'visible' && e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent.slice(0, 40)));
      const wide = await n.locator('[data-model-subscriptions]').evaluate((box) => { const right = box.getBoundingClientRect().right + 1; return [...box.querySelectorAll('p, span, button')].filter((e) => e.getClientRects().length && e.getBoundingClientRect().right > right).map((e) => e.textContent.slice(0, 40)); });
      check(cut.length === 0 && wide.length === 0, `${state}: nothing is cut (${[...cut, ...wide].join('|')})`);
      if (SHOTS) { await note.scrollIntoViewIfNeeded(); await n.screenshot({ path: path.join(SHOTS, `13-note-${history ? 'on' : 'off'}-${w}-${locale}-${scheme}.png`) }); }
      await c2.close();
    }
  }
  await ctx.close();
  child.kill();
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined, args: ['--no-sandbox'] });
  for (const [width, height] of [[1440, 900], [390, 844]]) for (const scheme of ['dark', 'light']) {
    try { await run(browser, { width, height, scheme }); } catch (e) { check(false, `${width} ${scheme}: ${String(e.message).split('\n').slice(0, 3).join(' ')}`); }
  }
  await browser.close();
  console.log(`DONE: failed=${failed}`);
  process.exit(failed ? 1 : 0);
})();
