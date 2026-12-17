#!/usr/bin/env node
// Playwright verification + 6-viewport polish capture for #4121:
// Free chat Tools popover must NOT list "Project documents" as active outside a project,
// while project chat Tools popover MUST still list "Project documents" active and toggleable.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const ALLOW_FAIL = process.env.QA_ALLOW_BEFORE === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, msg) => {
  if (!ok) failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};

const freePort = () =>
  new Promise((res, rej) => {
    const s = net.createServer();
    s.once('error', rej);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => res(port));
    });
  });

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_PER_CHAT_MODEL: '1' },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base };
    } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, `${name}.png`);
  await p.screenshot({ path: file, fullPage: false });
  console.log(`SHOT: ${file}`);
};

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-member');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1000);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(600);
  }
}

const VIEWPORTS = [
  { name: '1280x720-dark', opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' } },
  { name: '1280x720-light', opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'light' } },
  { name: '1440x900-dark', opts: { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' } },
  { name: '390x844-dark', opts: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '568x320-dark', opts: { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' } },
  { name: '820x1180-touch-dark', opts: { viewport: { width: 820, height: 1180 }, hasTouch: true, colorScheme: 'dark' } },
];

(async () => {
  const { child, base } = await startStub();
  const executablePath = process.env.QA_CHROME_PATH || undefined;
  const browser = await chromium.launch({ executablePath });
  try {
    for (const vp of VIEWPORTS) {
      const ctx = await browser.newContext(vp.opts);
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      if (vp.opts.colorScheme === 'light') {
        await p.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
      }

      // 1. Free chat (#/chat): open Tools popover
      await p.goto(`${base}/#/chat`);
      await p.locator('.composer button[data-control="tools"]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('.composer button[data-control="tools"]').click();
      const sheet = p.locator('[data-tools-sheet]');
      await sheet.waitFor({ state: 'visible', timeout: 10000 });
      await sheet.locator('section[aria-label="Personal tools"]').waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForTimeout(200);

      const projDocsCount = await sheet.locator('[data-tool="project-docs"]').count();
      const emptyStdSection = await sheet.locator('section[aria-label="Standard tools"]').count();
      const sheetOverflow = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
      const docOverflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

      check(projDocsCount === 0, `${vp.name} free chat: Project documents switch hidden (count=${projDocsCount})`);
      check(emptyStdSection === 0, `${vp.name} free chat: empty Standard tools section hidden (count=${emptyStdSection})`);
      check(sheetOverflow <= 1 && docOverflow <= 1, `${vp.name} free chat: overflow sheet=${sheetOverflow}px doc=${docOverflow}px`);
      check(errors.length === 0, `${vp.name} free chat: zero page errors (${errors.join('; ')})`);
      await shot(p, `free-chat-${vp.name}`);

      // Close popover
      await p.keyboard.press('Escape');
      await sheet.waitFor({ state: 'detached', timeout: 5000 }).catch(() => {});

      // 2. Project chat (#/chat/qa-p1): Project documents MUST still show and be active
      if (vp.name === '1280x720-dark' || vp.name === '390x844-dark') {
        await p.goto(`${base}/#/chat/qa-p1`);
        await p.locator('.composer button[data-control="tools"]').waitFor({ state: 'visible', timeout: 15000 });
        await p.locator('.composer button[data-control="tools"]').click();
        await sheet.waitFor({ state: 'visible', timeout: 10000 });
        await sheet.locator('[data-tool="project-docs"]').waitFor({ state: 'visible', timeout: 10000 }).catch(() => {});
        await p.waitForTimeout(200);
        const inProjDocs = await sheet.locator('[data-tool="project-docs"]').count();
        const checked = inProjDocs ? await sheet.locator('[data-tool="project-docs"]').getAttribute('aria-checked') : null;
        check(inProjDocs === 1 && checked === 'true', `${vp.name} project chat: Project documents shown and ON (count=${inProjDocs}, checked=${checked})`);
        await shot(p, `project-chat-${vp.name}`);
      }

      await ctx.close();
    }

    // 3. Keyboard-open view (390x520 simulated virtual keyboard while Tools drawer is open)
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 520 }, isMobile: true, hasTouch: true, colorScheme: 'dark' });
      const p = await ctx.newPage();
      await p.goto(`${base}/#/chat`);
      await signIn(p);
      await p.goto(`${base}/#/chat`);
      await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 15000 });
      await p.locator('textarea[aria-label="Message"]').focus();
      await p.locator('.composer button[data-control="tools"]').click();
      const sheet = p.locator('[data-tools-sheet]');
      await sheet.waitFor({ state: 'visible', timeout: 10000 });
      await sheet.locator('section[aria-label="Personal tools"]').waitFor({ state: 'visible', timeout: 10000 });
      await p.waitForTimeout(200);
      const projDocsCount = await sheet.locator('[data-tool="project-docs"]').count();
      const overflow = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(projDocsCount === 0, `keyboard-open-390x520: Project documents hidden (count=${projDocsCount})`);
      check(overflow <= 1, `keyboard-open-390x520: overflow=${overflow}px`);
      await shot(p, 'keyboard-open-390x520');
      await ctx.close();
    }
  } finally {
    await browser.close();
    await stopStub(child);
  }
  console.log(`DONE: failed=${failed}`);
  process.exit(ALLOW_FAIL ? 0 : (failed ? 1 : 0));
})();
