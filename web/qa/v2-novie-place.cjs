#!/usr/bin/env node
// Browser check of one promise of Novie's page: what he reads stays exactly where it is. A long talk on the stub server's made-up door, real layout and scrolling.
// - "Show earlier messages", at the very top and further down
// - something above him that is ready late, also inside the long answer he is reading
// - back in the app: what he has loaded is still there, what is new comes after it, and he hasn't moved
// - at the end he stays at the end, also when the keyboard takes half of the room; further up he stays where he reads
// QA_DIST names another build: on the one before this check it has to fail.
'use strict';
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(__dirname, '..', '..', 'reports', 'novie-tab'));
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core');
const SIZES = [{ name: '393x852', width: 393, height: 852, phone: true }, { name: '1280x720', width: 1280, height: 720 }];
let failed = 0, passed = 0;
const check = (ok, what, seen) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${what}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };

async function stub(on) {
  const port = await new Promise((r) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => r(p)); }); });
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'novies-place', QA_NOVIE_TAB: on ? '1' : '' }, stdio: 'ignore' });
  const base = `http://localhost:${port}`;
  for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 100)); }
  throw new Error('stub server did not start');
}
const door = async (base, set) => (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set }) })).json();

async function signIn(page) {
  await page.locator('.slim-menu, textarea, input[autocomplete^="username"], [data-novie-tab], button:has-text("Use a password instead")').first().waitFor({ timeout: 30000 });
  if (await page.locator('.slim-menu, textarea, [data-novie-tab]').count()) return;
  const use = page.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await page.locator('input[autocomplete^="username"]').fill('qa-v2');
  await page.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await page.locator('button[type=submit]').click();
  await page.waitForTimeout(800);
  const later = page.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
}

/** His passkey in this browser, or none. */
async function passkey(ctx, page, base) {
  const { key } = await door(base);
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 } });
}

const LONG = (n) => [`Message ${n}.`, ...Array.from({ length: 12 }, (_, i) => `Part ${i + 1} of ${n}. ${'A few more words about nothing at all. '.repeat(4)}`)].join('\n\n');
const talk = (to) => Array.from({ length: to }, (_, i) => ({ message: `m_${i}`, at: new Date(Date.now() - (to - i) * 60000).toISOString(), who: i % 2 ? 'novie' : 'him', text: i % 10 === 5 ? LONG(i) : `Message ${i}.`, cut: false, pictures: 0 }));

async function walk(browser, size) {
  const { child, base } = await stub(true);
  const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, colorScheme: 'dark', isMobile: !!size.phone, hasTouch: !!size.phone, reducedMotion: 'reduce' });
  const at = size.name;
  try {
    await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
    const page = await ctx.newPage();
    await door(base, { history: talk(160) });
    await page.goto(`${base}/#/agents`);
    await signIn(page);
    await page.goto(`${base}/#/agents`);
    await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
    await passkey(ctx, page, base);
    await page.locator('[data-novie-unlock]').click();
    await page.getByText('Message 159.', { exact: true }).waitFor({ timeout: 15000 });
    await page.evaluate(() => {
      const el = document.querySelector('.nt-scroll');
      const leaves = () => [...el.querySelectorAll('.msg-u, article p')];
      window.qa = {
        find: (text) => leaves().find((x) => x.textContent.startsWith(text)),
        top: (text) => { const x = window.qa.find(text); return x ? x.getBoundingClientRect().top - el.getBoundingClientRect().top : null; },
        // What stands first in the view, whole.
        first: () => { const v = el.getBoundingClientRect().top; return leaves().find((x) => x.getBoundingClientRect().top >= v).textContent.slice(0, 24); },
        to: (y) => { el.scrollTop = y; },
        to2: (text, y) => { el.scrollTop += window.qa.top(text) - y; },
        toEnd: () => { el.scrollTop = el.scrollHeight; },
        below: () => el.scrollHeight - el.scrollTop - el.clientHeight,
      };
    });
    const quiet = () => page.evaluate(() => new Promise((r) => { let n = 6; const f = () => { n -= 1; if (n) requestAnimationFrame(f); else r(); }; f(); }));
    const top = (text) => page.evaluate((x) => window.qa.top(x), text);
    /** What he reads now, and whether it is still there after `what`. */
    const stays = async (what, act, reads) => {
      await quiet();
      const text = reads ?? await page.evaluate(() => window.qa.first()), was = await top(text);
      await act(); await quiet();
      const now = await top(text);
      check(was !== null && now !== null && Math.abs(now - was) <= 1, `${at}: ${what}: what he reads stays where it is`, { text, was, now });
    };
    const older = async (oldest, far) => { const b = page.locator('.nt-older'); if (far) await b.evaluate((x) => x.click()); /* a press by the script would first scroll to it */ else if (size.phone) await b.tap(); else await b.click(); await page.waitForFunction((x) => !!window.qa.find(x), oldest, { timeout: 8000 }).catch(() => {}); };

    await page.evaluate(() => window.qa.to(0));
    await stays('earlier messages, from the very top', () => older('Message 60.'));
    await page.screenshot({ path: path.join(OUT, `place-${at}-1-earlier.png`) });
    await stays('something further up is ready late', () => page.evaluate(() => { window.qa.find('Message 62.').style.paddingBottom = '300px'; }));
    await stays('and gets smaller again', () => page.evaluate(() => { window.qa.find('Message 62.').style.paddingBottom = ''; }));
    await page.evaluate(() => window.qa.to2('Part 9 of 95.', 120));
    await stays('ready late inside the long answer he reads', () => page.evaluate(() => { window.qa.find('Part 2 of 95.').style.paddingBottom = '240px'; }), 'Part 9 of 95.');

    // Another app, and back: three more have been said.
    await door(base, { history: talk(163) });
    await stays('back in the app', async () => {
      await page.evaluate(() => window.dispatchEvent(new Event('online')));
      await page.waitForFunction(() => !!window.qa.find('Message 162.'), null, { timeout: 8000 }).catch(() => {});
    }, 'Part 9 of 95.');
    const there = await page.evaluate(() => Array.from({ length: 103 }, (_, i) => i + 60).filter((n) => !window.qa.find(`Message ${n}.`)));
    check(there.length === 0, `${at}: back in the app: what he has loaded is there, and what is new too, without a hole`, there);
    await page.screenshot({ path: path.join(OUT, `place-${at}-2-back.png`) });

    // Her door starts again and forgets the way to earlier messages; he is still unlocked. One more is said, and he comes back.
    await door(base, { forgetPages: true, history: talk(164) });
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await page.waitForFunction(() => !!window.qa.find('Message 163.'), null, { timeout: 8000 }).catch(() => {});
    await page.evaluate(() => window.qa.to(60));
    await stays('earlier messages, a little further down, after a restart of her door', () => older('Message 10.', true));
    const all = await page.evaluate(() => Array.from({ length: 164 }, (_, i) => i).filter((n) => !window.qa.find(`Message ${n}.`)));
    check(all.every((n, i) => n === i), `${at}: after a restart of her door the earlier ones are there, without a hole`, all.slice(-5));

    await page.evaluate(() => window.qa.toEnd()); await quiet();
    await page.waitForTimeout(1100); // longer ago than a press that opens something
    await page.evaluate(() => { window.qa.find('Message 161.').style.paddingBottom = '300px'; }); await quiet();
    check(await page.evaluate(() => window.qa.below()) <= 1, `${at}: at the end he stays at the end`, await page.evaluate(() => window.qa.below()));
    const room = async (height) => { await page.setViewportSize({ width: size.width, height }); await quiet(); };
    await page.evaluate(() => window.qa.toEnd()); await quiet();
    for (const height of [size.height - 330, size.height]) { await room(height); check(await page.evaluate(() => window.qa.below()) <= 1, `${at}: the keyboard, room for ${height}: the end stays in view`, await page.evaluate(() => window.qa.below())); }
    await page.evaluate(() => window.qa.to2('Part 9 of 95.', 120));
    await stays('the keyboard opens while he reads', () => room(size.height - 330), 'Part 9 of 95.');
    await stays('and closes', () => room(size.height), 'Part 9 of 95.');
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await ctx.pages()[0]?.screenshot({ path: path.join(OUT, `place-${at}-broken.png`) }).catch(() => {}); } finally { await ctx.close(); child.kill(); }
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try { await Promise.all(SIZES.map((size) => walk(browser, size))); } finally { await browser.close(); }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
