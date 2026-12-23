#!/usr/bin/env node
// Browser QA proof for Settings > Service tokens:
// Walks synthetic QA admin (qa-v2) and QA member (qa-member) across desktop (1280x800) and
// mobile (390x844), light and dark themes. Captures list, create, show-once, revoke, and
// member-hidden states against the loopback stub server. Mints and revokes only QA tokens.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let PORT = Number(process.env.QA_PORT || 31902);
let BASE = `http://127.0.0.1:${PORT}`;
const freePort = () => new Promise((res, rej) => {
  const s = net.createServer();
  s.once('error', rej);
  s.listen(0, '127.0.0.1', () => {
    const { port } = s.address();
    s.close(() => res(port));
  });
});

const SIZES = {
  desktop: { viewport: { width: 1280, height: 800 } },
  mobile: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true },
};

let failed = 0;
const check = (ok, msg) => {
  if (!ok) failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};

const shot = async (page, name) => {
  if (process.env.QA_SHOTS_STDOUT === '1') {
    const buf = await page.screenshot({ fullPage: false });
    console.log(`SHOT ${name} ${buf.toString('base64')}`);
  }
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub() {
  PORT = await freePort();
  BASE = `http://127.0.0.1:${PORT}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${BASE}/api/ready`)).status < 500) return child;
    } catch { /* waiting for stub */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

async function signIn(page, user) {
  await page.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await page.locator('textarea').count()) return;
  const use = page.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await page.locator('input[autocomplete^="username"]').fill(user);
  await page.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await page.locator('button[type=submit]').click();
  await page.waitForTimeout(1200);
  const later = page.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await page.waitForTimeout(800);
  }
}

async function openAt(browser, size, scheme, hash, user) {
  const ctx = await browser.newContext({ ...SIZES[size], colorScheme: scheme });
  await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
  const page = await ctx.newPage();
  const seen = { errors: [], svcReqs: [] };
  page.on('pageerror', (e) => seen.errors.push(e.message));
  page.on('request', (req) => {
    if (req.url().includes('/api/admin/service-tokens')) seen.svcReqs.push(`${req.method()} ${req.url()}`);
  });
  await page.goto(`${BASE}/#/chat`);
  await page.waitForTimeout(400);
  await signIn(page, user);
  await page.goto(`${BASE}/${hash}`);
  await page.waitForTimeout(800);
  return { ctx, page, seen };
}

const overflow = (page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

async function walkAdmin(browser, size, scheme) {
  const at = `admin ${size} ${scheme}`;
  const label = `qa-hermes-${size[0]}${scheme[0]}`;
  const { ctx, page, seen } = await openAt(browser, size, scheme, '#/settings/service-tokens', 'qa-v2');
  const settings = page.locator('[data-settings-page]');
  await settings.waitFor({ state: 'visible', timeout: 20000 });
  const pane = settings.locator('[data-service-tokens-pane]');
  await pane.waitFor({ state: 'visible', timeout: 15000 });
  await pane.locator('[data-service-token-row="qa-n8n"]').waitFor({ state: 'visible', timeout: 15000 });

  // A phone opens the section inside Accounts & AI; a wide screen has a page for it.
  const holder = size === 'mobile' ? '[data-section-body="service-tokens"]' : '[data-settings-section="service-tokens"]';
  check(await settings.locator(holder).first().isVisible(), `${at}: the address opens Service tokens`);
  check((await pane.locator('[data-service-token-row="qa-hermes-seed"] [data-owner-priority-badge]').count()) === 1, `${at}: seeded owner token has Owner priority badge`);
  check((await pane.locator('[data-service-token-row="qa-n8n"] [data-owner-priority-badge]').count()) === 0, `${at}: ordinary token has no Owner priority badge`);
  check(!(await pane.innerText()).includes('nvs_'), `${at}: list does not leak token secret`);
  check((await overflow(page)) <= 1, `${at}: list has no horizontal overflow (${await overflow(page)}px)`);
  await shot(page, `svctok-${size}-${scheme}-list`);

  // An existing key: the switch takes its end off, off again asks for days first, and the key is never shown.
  const seedRow = pane.locator('[data-service-token-row="qa-n8n"]');
  const seedSwitch = seedRow.getByRole('switch', { name: 'Never expires: qa-n8n' });
  const seedEnd = () => seedRow.locator('dd').nth(1).innerText();
  await seedRow.scrollIntoViewIfNeeded();
  check((await seedSwitch.getAttribute('aria-checked')) === 'false', `${at}: a key with an end has its switch off`);
  await seedSwitch.click();
  await seedRow.getByRole('status').waitFor({ state: 'visible', timeout: 10000 });
  check((await seedSwitch.getAttribute('aria-checked')) === 'true' && (await seedEnd()) === 'Never', `${at}: the key in use never expires now (${await seedEnd()})`);
  check(!(await pane.innerText()).includes('nvs_'), `${at}: its secret is not shown`);
  const lineHeight = await seedRow.locator('[data-key-expiry] label').first().evaluate((el) => el.getBoundingClientRect().height);
  check(lineHeight >= 44, `${at}: the switch line is touch-sized (${lineHeight}px)`);
  await page.waitForTimeout(250);
  await shot(page, `svctok-${size}-${scheme}-row-never`);
  await page.reload();
  await seedRow.waitFor({ state: 'visible', timeout: 20000 });
  check((await seedSwitch.getAttribute('aria-checked')) === 'true', `${at}: still so after a reload`);
  await seedRow.scrollIntoViewIfNeeded();
  await seedSwitch.focus();
  await page.keyboard.press('Space');
  const seedDays = seedRow.locator('input[name="days"]');
  await seedDays.waitFor({ state: 'visible', timeout: 5000 });
  check(await seedDays.evaluate((el) => el === document.activeElement), `${at}: the days field has the keyboard`);
  check((await seedEnd()) === 'Never', `${at}: nothing changed before Save`);
  await page.waitForTimeout(250);
  await shot(page, `svctok-${size}-${scheme}-row-days`);
  check((await overflow(page)) <= 1, `${at}: the days question has no horizontal overflow`);
  await page.keyboard.press('Escape');
  await seedDays.waitFor({ state: 'detached', timeout: 5000 });
  check((await seedSwitch.getAttribute('aria-checked')) === 'true' && (await seedSwitch.evaluate((el) => el === document.activeElement)), `${at}: Escape puts the switch back and keeps the keyboard there`);
  check(await settings.isVisible(), `${at}: Escape leaves Settings open`);
  await seedSwitch.click();
  await seedDays.fill('400');
  await page.keyboard.press('Enter');
  await seedRow.getByRole('alert').waitFor({ state: 'visible', timeout: 5000 });
  await shot(page, `svctok-${size}-${scheme}-row-wrong`);
  await seedDays.fill('45');
  await page.keyboard.press('Enter');
  await seedDays.waitFor({ state: 'detached', timeout: 10000 });
  check((await seedSwitch.getAttribute('aria-checked')) === 'false' && (await seedEnd()) !== 'Never', `${at}: it ends in 45 days again (${await seedEnd()})`);

  // Create form: fill label, verify owner-scope explanation + client-side rule, then satisfy rule.
  const nameInput = pane.locator('#service-token-name');
  await nameInput.scrollIntoViewIfNeeded();
  await nameInput.fill(label);

  const ownerLabel = pane.locator('fieldset label', { has: page.locator('span.font-mono', { hasText: /^inference:owner$/ }) });
  const localLabel = pane.locator('fieldset label', { has: page.locator('span.font-mono', { hasText: /^inference:local$/ }) });
  await ownerLabel.scrollIntoViewIfNeeded();
  check(
    (await ownerLabel.innerText()).includes('Requests count as you: they get priority and hold the model for you. Use only for chats you start.'),
    `${at}: inference:owner explanation matches required copy`,
  );
  await ownerLabel.locator('input[type="checkbox"]').check();
  await pane.locator('[data-owner-rule-error]').waitFor({ state: 'visible', timeout: 5000 });
  check(await pane.locator('form button[type="submit"]').isDisabled(), `${at}: submit disabled when owner lacks inference/inference:local`);

  // Satisfy rule with inference:local and set expiry to 30 days.
  await localLabel.locator('input[type="checkbox"]').check();
  const newNever = pane.locator('#service-token-never');
  check((await newNever.getAttribute('aria-checked')) === 'true' && (await pane.locator('#service-token-days').count()) === 0, `${at}: a new key never expires unless changed`);
  await newNever.scrollIntoViewIfNeeded();
  await shot(page, `svctok-${size}-${scheme}-create-never`);
  await newNever.click();
  await pane.locator('#service-token-days').fill('30');
  await pane.locator('form button[type="submit"]').scrollIntoViewIfNeeded();
  check(!(await pane.locator('form button[type="submit"]').isDisabled()), `${at}: submit enabled once inference:local selected`);
  check((await overflow(page)) <= 1, `${at}: create form has no horizontal overflow`);
  await shot(page, `svctok-${size}-${scheme}-create`);

  // Submit and verify show-once card.
  await pane.locator('form button[type="submit"]').click();
  const once = pane.locator('[data-service-token-once]');
  await once.waitFor({ state: 'visible', timeout: 15000 });
  await once.scrollIntoViewIfNeeded();
  const secretVal = await once.locator('textarea').inputValue();
  check(secretVal.startsWith('nvs_qa_'), `${at}: show-once displays minted synthetic token`);
  check((await once.innerText()).toLowerCase().includes("you won't see it again"), `${at}: show-once warning visible`);
  check((await once.locator('[data-owner-priority-badge]').count()) === 1, `${at}: show-once shows Owner priority badge`);
  check((await overflow(page)) <= 1, `${at}: show-once has no horizontal overflow`);
  await shot(page, `svctok-${size}-${scheme}-show-once`);

  // Dismiss show-once and verify secret is gone and new token is in the list.
  await once.getByRole('button', { name: 'Done', exact: true }).click();
  await once.waitFor({ state: 'detached', timeout: 5000 });
  check(!(await pane.innerHTML()).includes(secretVal), `${at}: secret removed from DOM after Done`);
  const newRow = pane.locator(`[data-service-token-row="${label}"]`);
  await newRow.waitFor({ state: 'visible', timeout: 10000 });
  check((await newRow.locator('[data-owner-priority-badge]').count()) === 1, `${at}: minted token in list has Owner priority badge`);

  // Revoke flow: open confirm dialog, capture screenshot, confirm, verify removed.
  await newRow.scrollIntoViewIfNeeded();
  await newRow.getByRole('button', { name: `Revoke app access key ${label}` }).click();
  const alertDlg = page.getByRole('alertdialog');
  await alertDlg.waitFor({ state: 'visible', timeout: 10000 });
  await page.waitForTimeout(300);
  check((await alertDlg.innerText()).includes(`Revoke ${label}?`), `${at}: revoke confirm dialog names token`);
  await shot(page, `svctok-${size}-${scheme}-revoke-confirm`);
  await alertDlg.getByRole('button', { name: 'Revoke key', exact: true }).click();
  await newRow.waitFor({ state: 'detached', timeout: 10000 });
  check((await pane.locator(`[data-service-token-row="${label}"]`).count()) === 0, `${at}: revoked token removed from list`);
  await shot(page, `svctok-${size}-${scheme}-revoked`);

  check(seen.errors.length === 0, `${at}: zero page errors (${seen.errors.join('; ')})`);
  await ctx.close();
}

async function walkMember(browser, size, scheme) {
  const at = `member ${size} ${scheme}`;
  const { ctx, page, seen } = await openAt(browser, size, scheme, '#/settings/service-tokens', 'qa-member');
  await page.locator('[data-accounts-ai-pane]').waitFor({ state: 'visible', timeout: 20000 });
  check((await page.locator('[data-settings-section="service-tokens"]').count()) === 0, `${at}: the Service tokens section is hidden`);
  check((await page.locator('[data-service-tokens-pane]').count()) === 0, `${at}: pane is not mounted for member`);
  check(seen.svcReqs.length === 0, `${at}: zero /api/admin/service-tokens requests (${seen.svcReqs.join(', ')})`);
  check(seen.errors.length === 0, `${at}: zero page errors`);
  await shot(page, `svctok-${size}-${scheme}-member-hidden`);
  await ctx.close();
}

(async () => {
  const launchOpts = process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' };
  const browser = await chromium.launch(launchOpts);
  try {
    // The stub holds one signed-in account at a time, so admin and member each get a fresh stub.
    const adminStub = await startStub();
    try {
      for (const size of ['desktop', 'mobile']) {
        for (const scheme of ['light', 'dark']) {
          await walkAdmin(browser, size, scheme);
        }
      }
    } finally {
      await stopStub(adminStub);
    }
    const memberStub = await startStub();
    try {
      for (const size of ['desktop', 'mobile']) {
        for (const scheme of ['light', 'dark']) {
          await walkMember(browser, size, scheme);
        }
      }
    } finally {
      await stopStub(memberStub);
    }
  } finally {
    await browser.close();
  }
  console.log(`v2-service-tokens: ${failed === 0 ? 'ALL PASSED' : `${failed} FAILED`}`);
  process.exit(failed === 0 ? 0 : 1);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
