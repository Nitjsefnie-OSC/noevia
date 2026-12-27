#!/usr/bin/env node
// Playwright check for noevia-web#349: in Settings > Members, "Recovery link" (and "Create invitation link") made a link but
// showed it in a panel at the foot of the page, off-screen on a phone, so the tap looked like it did nothing. The made link
// must now open in a dialog that is inside the viewport, with focus in it, at 1280x800 and 390x844 (touch), against the stub
// server (mocked API routes; never a live server). While the dialog is open the row buttons stay off, so one tap makes one
// link; "Done" closes it and turns them back on.
//   npm run build && QA_SHOTS=<dir> node qa/v2-made-link-dialog-349.cjs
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
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

/** A catalogue value read from the source, so the check follows the copy. */
function word(area, key) {
  const text = fs.readFileSync(path.join(ROOT, 'src', 'v2', 'i18n', area, 'en-GB.ts'), 'utf8');
  const m = new RegExp(`"${key.replace(/\./g, '\\.')}": ("(?:[^"\\\\]|\\\\.)*")`).exec(text);
  if (!m) throw new Error(`${area}/en-GB has no ${key}`);
  return JSON.parse(m[1]);
}
const account = (k) => word('account', k);

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}
const post = (p, body = {}) => fetch(`${BASE}${p}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });

/** The element's box lies wholly inside the window (what a person can see without scrolling). */
const inViewport = (loc) => loc.evaluate((el) => {
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.height > 0 && r.top >= 0 && r.left >= 0 && r.bottom <= window.innerHeight && r.right <= window.innerWidth;
});

/** Taps `trigger`, then checks the dialog that holds the made link: visible, inside the viewport, focus in it, one request. */
async function madeLinkDialog(page, tag, what, trigger, expected, tap, apiPath) {
  const made = [];
  const onReq = (r) => { if (r.method() === 'POST' && apiPath.test(new URL(r.url()).pathname)) made.push(r.url()); };
  page.on('request', onReq);
  try {
    await trigger.scrollIntoViewIfNeeded();
    await tap(trigger);
    // The dialog is named by the link's title: the Settings dialog around the pane (which held the old bottom panel) does not count.
    const dialog = page.getByRole('dialog', { name: expected.title, exact: true });
    await dialog.waitFor({ state: 'visible', timeout: 10000 });
    // Let the open animation (fade + scale) finish, so the boxes and the screenshot show the settled dialog.
    await dialog.evaluate((el) => Promise.all(el.getAnimations({ subtree: true }).map((a) => a.finished.catch(() => undefined))));
    pass(`${tag}: ${what}: a dialog with the link opens`);
    const box = dialog.getByRole('textbox', { name: account('account.admin.theLink'), exact: true });
    check(await inViewport(dialog), `${tag}: ${what}: the dialog is inside the ${await page.evaluate(() => `${window.innerWidth}x${window.innerHeight}`)} viewport`);
    check(await inViewport(box), `${tag}: ${what}: the link field is inside the viewport`);
    check(await inViewport(dialog.getByRole('button', { name: account('account.admin.copyLink') })), `${tag}: ${what}: the Copy button is inside the viewport`);
    check(await inViewport(dialog.getByRole('button', { name: word('common', 'common.done'), exact: true })), `${tag}: ${what}: the Done button is inside the viewport`);
    check(await dialog.evaluate((el) => el.contains(document.activeElement)), `${tag}: ${what}: focus moved into the dialog`);
    check((await dialog.getByRole('heading').first().innerText()).trim() === expected.title, `${tag}: ${what}: the dialog is titled "${expected.title}"`);
    check((await dialog.innerText()).includes(account('account.admin.linkOnce')), `${tag}: ${what}: the "shown once" warning is in the dialog`);
    const url = new URL(await box.inputValue());
    check(url.origin === BASE && url.searchParams.has(expected.param), `${tag}: ${what}: the field holds a ${expected.param} link`);
    check(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${tag}: ${what}: no sideways scroll`);
    await shot(page, `349-${expected.param}-dialog-${tag}`);

    // A second tap on the trigger while the link is shown must not make another link.
    check(await trigger.isDisabled(), `${tag}: ${what}: the button stays off while the link is shown`);
    await trigger.dispatchEvent('click').catch(() => undefined);
    await page.waitForTimeout(300);
    check(made.length === 1, `${tag}: ${what}: one tap made exactly one link (${made.length})`);

    await tap(dialog.getByRole('button', { name: word('common', 'common.done'), exact: true }));
    await dialog.waitFor({ state: 'hidden', timeout: 5000 });
    check(!(await trigger.isDisabled()), `${tag}: ${what}: Done closes the dialog and turns the button back on`);
  } finally { page.off('request', onReq); }
}

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}x${opts.viewport.height}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  const login = await post('/api/auth/login/password', { username: 'qa-v2', password: 'qa-v2-password' });
  if (login.status !== 200) throw new Error(`sign-in failed (${login.status})`);
  const ctx = await browser.newContext({ ...opts, colorScheme: 'light' });
  const page = await ctx.newPage();
  page.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  try {
    await page.goto(`${BASE}/ui-v2.html#/settings/members`);
    // Located by its label attribute, not its role, so the check can still read it while a modal hides the page from the a11y tree.
    const recovery = page.locator(`button[aria-label="${account('account.admin.recoveryFor').replace('{name}', 'QA Sam')}"]`);
    await recovery.waitFor({ state: 'visible', timeout: 20000 });
    await madeLinkDialog(page, tag, 'recovery link', recovery,
      { title: account('account.admin.recoveryTitle').replace('{name}', 'QA Sam'), param: 'recovery' }, tap, /^\/api\/admin\/users\/[^/]+\/recovery$/);

    // includeHidden: while the modal is open the page behind it is hidden from the a11y tree, and the check still reads the button.
    const invite = page.getByRole('button', { name: account('account.admin.createInvite'), exact: true, includeHidden: true });
    await madeLinkDialog(page, tag, 'invitation link', invite,
      { title: account('account.admin.inviteTitleMember'), param: 'invite' }, tap, /^\/api\/admin\/invitations$/);
  } catch (e) {
    fail(`${tag}: ${e.message.split('\n')[0]}`);
    await shot(page, `349-error-${tag}`).catch(() => undefined);
  } finally { await ctx.close(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const opts of [{ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true }, { viewport: { width: 1280, height: 800 } }]) {
      const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
      try {
        await waitUp();
        await runViewport(browser, opts);
      } finally { server.kill(); await new Promise((r) => setTimeout(r, 300)); }
    }
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
