#!/usr/bin/env node
// L38 PR 7b: Playwright check of the one Composer with its Tools button and sheet, at 1440x900 and at a 390x844 touch phone, against the synthetic stub
// (`QA_CODE=1` so the code harness is on, as on a server that has it). It replaces v2-one-composer-l38-7a.cjs (the Web chip and the + menu are gone).
//   npm run build && QA_SHOTS=<dir> node qa/v2-tools-sheet-l38-7b.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31811);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

const SAME = ['attach', 'tools', 'model', 'send'];

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p, username) {
  // With the code harness on, a signed-in administrator lands on Agents, so "signed in" is the sign-in form going away, not the chat box showing.
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"]').first().waitFor({ state: 'visible', timeout: 10000 });
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('input[autocomplete="current-password"]').waitFor({ state: 'detached', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  await later.waitFor({ state: 'visible', timeout: 3000 }).then(() => later.click(), () => undefined);
}

/** The composer's controls, in page order, of the composer that is on screen. */
const controlsOf = (p) => p.evaluate(() => {
  const box = [...document.querySelectorAll('.composer')].find((el) => el.getBoundingClientRect().width > 0);
  return box ? [...box.querySelectorAll('[data-control]')].map((el) => el.getAttribute('data-control')) : null;
});

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' }).catch(() => undefined);
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  const lastChat = async () => (await (await p.request.get(`${BASE}/api/qa-last-chat`)).json()) || {};
  const send = async (text) => {
    await p.locator('textarea[aria-label="Message"]').fill(text);
    await p.locator('button[aria-label="Send"]:not([disabled])').click();
    await p.locator('[data-role="assistant"]', { hasText: `to: ${text}` }).last().waitFor({ state: 'visible', timeout: 15000 });
    return lastChat();
  };

  const noOld = async (where) => {
    check(await p.locator('button[data-mode-trigger], [role="radiogroup"][aria-label="What the next message does"]').count() === 0, `${tag} ${where}: no Chat | Task switch`);
    const text = await p.locator('body').innerText();
    check(!/Task runs inside a project|Runs a coding task|Open Projects/.test(text), `${tag} ${where}: no Task banner, no Open Projects link`);
    check(await p.locator('.composer button[data-control="plus"], .composer button[data-control="web"]').count() === 0, `${tag} ${where}: no + menu and no Web chip`);
  };

  // ── Chat home ──
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.locator('[data-control="send"]').waitFor({ state: 'visible', timeout: 10000 });
  await noOld('chat home');
  const chatHome = await controlsOf(p);
  check(JSON.stringify(chatHome) === JSON.stringify(SAME), `${tag} chat home controls: ${JSON.stringify(chatHome)}`);
  check(/Auto/.test(await p.locator('.composer [data-control="model"]').innerText()), `${tag} the Auto model picker is there`);
  await shot(p, `fix-7b-chat-home-${tag}`);

  // ── The Tools sheet: standard tools with switches, personal tools apart and off, web search per chat ──
  await tap(p.locator('.composer button[data-control="tools"]'));
  const sheet = p.locator('[data-tools-sheet]');
  await sheet.waitFor({ state: 'visible', timeout: 10000 });
  await sheet.locator('section[aria-label="Standard tools"] button[role="switch"]').first().waitFor({ state: 'visible', timeout: 10000 });
  const standard = await sheet.locator('section[aria-label="Standard tools"] button[role="switch"]').evaluateAll((els) => els.map((e) => [e.getAttribute('aria-label'), e.getAttribute('aria-checked')]));
  check(standard.length >= 1 && standard.every(([, on]) => on === 'true'), `${tag} standard tools are on: ${JSON.stringify(standard)}`);
  check(!standard.some(([label]) => /core/i.test(label || '')), `${tag} core is not listed`);
  check(!standard.some(([label]) => /web search/i.test(label || '')), `${tag} Web search is the one choice above, not a second switch`);
  const personal = await sheet.locator('section[aria-label="Personal tools"] button[role="switch"]').evaluateAll((els) => els.map((e) => [e.getAttribute('aria-label'), e.getAttribute('aria-checked')]));
  check(JSON.stringify(personal) === JSON.stringify([['Diary', 'false'], ['Files', 'false']]), `${tag} the Diary and Files are personal tools and are off: ${JSON.stringify(personal)}`);
  check(JSON.stringify(standard) === JSON.stringify([['Project documents', 'true']]), `${tag} the standard tools are Project documents only: ${JSON.stringify(standard)}`);
  check(await sheet.locator('[role="radiogroup"][aria-label="Web search"] [data-choice="auto"][aria-checked="true"]').count() === 1, `${tag} web search is Auto for this chat`);
  check(await sheet.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `${tag} the sheet does not scroll sideways`);
  await shot(p, `fix-7b-tools-sheet-${tag}`);

  // Pin web search Off for this chat, switch the Diary on for good: preferences are saved, the turn carries only webMode.
  await tap(sheet.locator('[role="radiogroup"][aria-label="Web search"] [data-choice="off"]'));
  await tap(sheet.locator('section[aria-label="Personal tools"] button[data-tool="diary"]'));
  await sheet.locator('section[aria-label="Personal tools"] button[data-tool="diary"][aria-checked="true"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.keyboard.press('Escape');
  await sheet.waitFor({ state: 'detached', timeout: 5000 }).catch(() => undefined);
  const body = await send(`QA tools sheet ${tag}`);
  check(body.webMode === 'off', `${tag} the turn pins web search off (${JSON.stringify(body.webMode)})`);
  check(!('turnToolboxes' in body) && !('toolboxes' in body) && body.webChip === false, `${tag} the turn carries no tool list and mirrors webMode off as webChip: false`);
  const prefs = await (await p.request.get(`${BASE}/api/account/preferences`)).json();
  check(JSON.stringify(prefs.tools) === JSON.stringify({ personal: ['diary'], off: [] }), `${tag} the Diary choice is saved with the account: ${JSON.stringify(prefs.tools)}`);
  await tap(p.locator('.composer button[data-control="tools"]'));
  await p.locator('[data-tools-sheet] section[aria-label="Personal tools"] button[data-tool="diary"][aria-checked="true"]').waitFor({ state: 'visible', timeout: 10000 });
  pass(`${tag} the saved Diary choice shows when the sheet opens again`);
  await shot(p, `fix-7b-tools-sheet-set-${tag}`);
  await tap(p.locator('[data-tools-sheet] section[aria-label="Personal tools"] button[data-tool="diary"]'));
  await p.locator('[data-tools-sheet] section[aria-label="Personal tools"] button[data-tool="diary"][aria-checked="false"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.keyboard.press('Escape');

  // ── Attach still works ──
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
  const [chooser] = await Promise.all([
    p.waitForEvent('filechooser', { timeout: 10000 }),
    tap(p.locator('.composer button[data-control="attach"]')),
  ]);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'l38-7b-'));
  const file = path.join(dir, 'qa-notes.txt');
  fs.writeFileSync(file, 'synthetic attachment for the composer check\n');
  await chooser.setFiles(file);
  await p.locator('.composer', { hasText: 'qa-notes.txt' }).first().waitFor({ state: 'visible', timeout: 15000 }).then(
    () => pass(`${tag} attach: the file shows in the composer`),
    () => fail(`${tag} attach: the file did not show in the composer`));
  fs.rmSync(dir, { recursive: true, force: true });

  // ── A chat inside a project, and the project page: the same controls ──
  await p.goto(`${BASE}/ui-v2.html#/chat/qa-p1`);
  await p.locator('[data-role="assistant"]').first().waitFor({ state: 'visible', timeout: 10000 });
  await noOld('project chat');
  const projectChat = await controlsOf(p);
  check(JSON.stringify(projectChat) === JSON.stringify(SAME), `${tag} project chat controls: ${JSON.stringify(projectChat)}`);
  await shot(p, `fix-7b-project-chat-${tag}`);
  await p.goto(`${BASE}/ui-v2.html#/projects/proj-qa1`);
  await p.locator('.composer [data-control="send"]').waitFor({ state: 'visible', timeout: 15000 });
  await noOld('project page');
  const projectPage = await controlsOf(p);
  check(JSON.stringify(projectPage) === JSON.stringify(SAME), `${tag} project page controls: ${JSON.stringify(projectPage)}`);
  check(JSON.stringify(projectPage) === JSON.stringify(chatHome), `${tag} Chat home and the project page draw the same controls`);
  const [projectChooser] = await Promise.all([
    p.waitForEvent('filechooser', { timeout: 10000 }),
    tap(p.locator('.composer button[data-control="attach"]')),
  ]);
  check(!!projectChooser, `${tag} the paperclip on the project page opens the project's file picker`);
  await shot(p, `fix-7b-project-page-${tag}`);

  check(errors.length === 0, `${tag} no page errors${errors.length ? `: ${errors.slice(0, 2).join(' | ')}` : ''}`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1' }, stdio: 'ignore' });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await runViewport(browser, { viewport: { width: 1440, height: 900 } });
    await runViewport(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1' });
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'one composer + Tools sheet: all checks passed');
  process.exit(failed ? 1 : 0);
})();
