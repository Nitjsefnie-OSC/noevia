#!/usr/bin/env node
// L38 PR 7a: ONE composer. Playwright at 1440x900 and 390x844 (touch, mobile UA) against the built app and the synthetic stub server, with the code harness ON
// (so the old "Chat | Task" switch would show for an administrator). Checks: no Chat | Task switch and no "Task runs inside a project" banner anywhere;
// Chat home, a project chat and a project page draw the same composer controls; the + menu holds only working items; the paperclip still attaches a file;
// the Web chip and the Auto model picker are still there (they go in PR 7b). Screenshots when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-one-composer-l38-7a.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31823);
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

const SAME = ['attach', 'plus', 'web', 'model', 'send'];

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

  const noTask = async (where) => {
    check(await p.locator('button[data-mode-trigger], [role="radiogroup"][aria-label="What the next message does"], [data-mode="codeTask"]').count() === 0, `${tag} ${where}: no Chat | Task switch`);
    const text = await p.locator('body').innerText();
    check(!/Task runs inside a project|Runs a coding task|Open Projects/.test(text), `${tag} ${where}: no "Task runs inside a project" banner, no Open Projects link`);
  };

  // ── Chat home (a free chat) ──
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.locator('[data-control="send"]').waitFor({ state: 'visible', timeout: 10000 });
  await noTask('chat home');
  const chatHome = await controlsOf(p);
  check(JSON.stringify(chatHome) === JSON.stringify(SAME), `${tag} chat home controls: ${JSON.stringify(chatHome)}`);
  check(await p.locator('.composer button[data-control="web"][aria-pressed]').count() === 1, `${tag} the Web chip is still there (PR 7b removes it)`);
  check(/Auto/.test(await p.locator('.composer [data-control="model"]').innerText()), `${tag} the Auto model picker is still there`);
  await shot(p, `fix-7a-chat-home-${tag}`);

  // The + menu: only the one working item in a free chat.
  await tap(p.locator('.composer button[data-control="plus"]'));
  await p.locator('[role="menu"]').waitFor({ state: 'visible', timeout: 5000 });
  const items = await p.locator('[role="menu"] [role="menuitem"]').allInnerTexts();
  check(JSON.stringify(items.map((t) => t.trim())) === JSON.stringify(['Tools and connections']), `${tag} + menu in a free chat: ${JSON.stringify(items)}`);
  check(await p.locator('[role="menu"] [role="menuitem"][data-disabled]').count() === 0, `${tag} + menu has nothing disabled`);
  await shot(p, `fix-7a-chat-plus-menu-${tag}`);
  await p.keyboard.press('Escape');
  await p.locator('[role="menu"]').waitFor({ state: 'detached', timeout: 5000 }).catch(() => undefined);

  // ── Attach still works: the paperclip opens the file picker and the file shows as a chip ──
  const [chooser] = await Promise.all([
    p.waitForEvent('filechooser', { timeout: 10000 }),
    tap(p.locator('.composer button[data-control="attach"]')),
  ]);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'l38-7a-'));
  const file = path.join(dir, 'qa-notes.txt');
  fs.writeFileSync(file, 'synthetic attachment for the composer check\n');
  await chooser.setFiles(file);
  await p.locator('.composer', { hasText: 'qa-notes.txt' }).first().waitFor({ state: 'visible', timeout: 15000 }).then(
    () => pass(`${tag} attach: the file shows in the composer`),
    () => fail(`${tag} attach: the file did not show in the composer`));
  await shot(p, `fix-7a-chat-attached-${tag}`);
  fs.rmSync(dir, { recursive: true, force: true });

  // ── A chat inside a project (it keeps its own attach and gains "Project files") ──
  await p.goto(`${BASE}/ui-v2.html#/chat/qa-p1`);
  await p.locator('[data-role="assistant"]').first().waitFor({ state: 'visible', timeout: 10000 });
  await noTask('project chat');
  const projectChat = await controlsOf(p);
  check(JSON.stringify(projectChat) === JSON.stringify(SAME), `${tag} project chat controls: ${JSON.stringify(projectChat)}`);
  await tap(p.locator('.composer button[data-control="plus"]'));
  await p.locator('[role="menu"]').waitFor({ state: 'visible', timeout: 5000 });
  const projectItems = (await p.locator('[role="menu"] [role="menuitem"]').allInnerTexts()).map((t) => t.trim());
  check(JSON.stringify(projectItems) === JSON.stringify(['Project files and instructions', 'Tools and connections']), `${tag} + menu in a project chat: ${JSON.stringify(projectItems)}`);
  await shot(p, `fix-7a-project-chat-${tag}`);
  await p.keyboard.press('Escape');

  // ── The project page ──
  await p.goto(`${BASE}/ui-v2.html#/projects/proj-qa1`);
  await p.locator('.composer [data-control="send"]').waitFor({ state: 'visible', timeout: 15000 });
  await noTask('project page');
  const projectPage = await controlsOf(p);
  check(JSON.stringify(projectPage) === JSON.stringify(SAME), `${tag} project page controls: ${JSON.stringify(projectPage)}`);
  check(JSON.stringify(projectPage) === JSON.stringify(chatHome), `${tag} Chat home and the project page draw the same controls`);
  await tap(p.locator('.composer button[data-control="plus"]'));
  await p.locator('[role="menu"]').waitFor({ state: 'visible', timeout: 5000 });
  const pageItems = (await p.locator('[role="menu"] [role="menuitem"]').allInnerTexts()).map((t) => t.trim());
  check(JSON.stringify(pageItems) === JSON.stringify(['Tools and connections']), `${tag} + menu on the project page (no link back to itself): ${JSON.stringify(pageItems)}`);
  await p.keyboard.press('Escape');
  const [projectChooser] = await Promise.all([
    p.waitForEvent('filechooser', { timeout: 10000 }),
    tap(p.locator('.composer button[data-control="attach"]')),
  ]);
  check(!!projectChooser, `${tag} the paperclip on the project page opens the project's file picker`);
  await shot(p, `fix-7a-project-page-${tag}`);

  check(errors.length === 0, `${tag} no page errors${errors.length ? `: ${errors.slice(0, 2).join(' | ')}` : ''}`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_CODE: '1' },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await runViewport(browser, { viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
    await runViewport(browser, {
      viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'light',
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1',
    });
  } catch (e) {
    fail(`run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'one composer: all checks passed');
  process.exit(failed ? 1 : 0);
})();
