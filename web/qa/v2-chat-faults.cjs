#!/usr/bin/env node
// Two faults of Chat that only a real browser can show, over the stub server with made-up chats: Rename puts the cursor into the name (mouse, keyboard, finger), and a
// file on a new chat that was not sent is still on it after a reload.   npm run build && node qa/v2-chat-faults.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
/** A new chat with a file on it, sent in each way he has: it is no new chat any more, so New chat, or the app opened again, begins another one. */
async function sentIsSent(browser) {
  const port = takePort(); const base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_STEER_QUEUE: '1' }, stdio: 'ignore' });
  try {
    for (let i = 0; i < 300; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    await Promise.all(['a suggestion', 'Enter', 'the Send button', 'a suggestion, then the app opened again', 'the queue', 'Send now', 'Regenerate'].map(async (way) => {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, locale: 'en-GB', reducedMotion: 'reduce' });
      try {
        await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
        const p = await ctx.newPage(); p.setDefaultTimeout(15000);
        const box = p.locator('textarea[aria-label="Message"]:visible'); const held = () => p.evaluate(() => localStorage.getItem('noevia:new-chat-files'));
        const inChat = async () => { await p.waitForFunction(() => /^#\/chat\/./.test(location.hash)); return p.evaluate(() => decodeURIComponent(location.hash.slice(7))); };
        const mine = (words) => p.locator('[data-role="user"]', { hasText: words }).last().waitFor();
        await p.goto(`${base}/ui-v2.html#/chat`); await box.waitFor();
        await p.locator('input[type="file"]').first().setInputFiles({ name: 'soup.txt', mimeType: 'text/plain', buffer: Buffer.from('leeks') });
        await p.locator('[aria-label="Files attached to your message"]').waitFor(); await p.waitForTimeout(300);
        const kept = await held(); check(!!kept, `sent with ${way}: the file is held before`);
        const within = ['the queue', 'Send now', 'Regenerate'].includes(way);
        const first = way === 'Regenerate' ? 'What is in it?' : 'holdstream what is in it?';
        if (way.startsWith('a suggestion')) await p.locator('.suggest button').first().click(); else { await box.fill(within ? first : 'What is in it?'); if (way === 'the Send button') await p.locator('button[aria-label="Send"]:visible').click(); else await box.press('Enter'); }
        const id = await inChat(); await p.locator('[data-role="assistant"]').first().waitFor(); await p.waitForTimeout(500);
        check((await held()) === null, `sent with ${way}: nothing is held any more`);
        if (within) {
          // As if it had been left behind: the next message lets go of it, however it is sent.
          await p.evaluate((x) => localStorage.setItem('noevia:new-chat-files', x), kept);
          if (way === 'Regenerate') { await p.locator('button[aria-label="Regenerate"]').last().click(); } else {
            await box.fill('A second message'); await box.press(way === 'Send now' ? 'Alt+Enter' : 'Enter');
            if (way === 'the queue') { await p.locator('button[aria-label="Remove queued message 1"]').waitFor(); await p.evaluate(async (chatId) => { await fetch('/api/qa-release-stream', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ chatId }) }); }, id); }
            await mine('A second message');
          }
          await p.waitForTimeout(500); check((await held()) === null, `${way}: nothing is held after it`);
        }
        if (way.endsWith('opened again')) { await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html#/chat`); await box.waitFor(); } else await p.getByRole('button', { name: 'New chat', exact: true }).or(p.getByRole('link', { name: 'New chat', exact: true })).first().click();
        await p.waitForTimeout(500);
        check((await p.locator('[data-role="user"]').count()) === 0, `sent with ${way}: New chat is empty`);
        await box.fill('Another matter'); await box.press('Enter'); await mine('Another matter');
        check((await inChat()) !== id, `sent with ${way}: the next one is another chat`);
      } catch (e) { check(false, `sent with ${way}: ${String(e.message).split('\n')[0]}`); } finally { await ctx.close(); }
    }));
  } finally { server.kill(); }
}
/** One browser, two tabs with the same unsent new chat and two files on it. The one sends it; the other must neither delete a file of the sent message nor make the chat new again.
 *  "Asleep": frozen while the first one sends, and without any sign of what happened meanwhile. */
async function twoTabs(browser) {
  const port = takePort(); const base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  try {
    for (let i = 0; i < 300; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    await Promise.all([[false, false], [false, true], [true, false], [true, true]].map(async ([restored, asleep]) => {
      const at = `two tabs, the second ${restored ? 'took the files up after a reload' : 'attached the files'}${asleep ? ' and sleeps' : ''}`;
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, locale: 'en-GB', reducedMotion: 'reduce' });
      try {
        await ctx.addInitScript(() => { for (const [on, what] of [[window, 'storage'], [window, 'focus'], [window, 'pageshow'], [document, 'visibilitychange']]) on.addEventListener(what, (e) => { if (window.__asleep) e.stopImmediatePropagation(); }, true); });
        await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
        const tab = async () => { const p = await ctx.newPage(); p.setDefaultTimeout(15000); await p.goto(`${base}/ui-v2.html#/chat`); await p.locator('textarea[aria-label="Message"]:visible').waitFor(); return p; };
        const chips = (p) => p.locator('[aria-label="Files attached to your message"] li'); const held = (p) => p.evaluate(() => localStorage.getItem('noevia:new-chat-files'));
        const two = await tab();
        await two.locator('input[type="file"]').first().setInputFiles(['soup.txt', 'plan.txt'].map((name) => ({ name, mimeType: 'text/plain', buffer: Buffer.from('leeks') })));
        await chips(two).nth(1).waitFor(); await two.waitForTimeout(300);
        const id = JSON.parse(await held(two)).chats[0].chatId;
        if (restored) { await two.reload(); await chips(two).nth(1).waitFor(); }
        const one = await tab(); await chips(one).nth(1).waitFor();
        await two.locator('[data-chat-row]:visible a').first().click(); await two.waitForTimeout(300);
        const cdp = await ctx.newCDPSession(two);
        if (asleep) { await two.evaluate(() => { window.__asleep = true; }); await cdp.send('Page.setWebLifecycleState', { state: 'frozen' }); }
        await one.bringToFront(); await one.locator('textarea[aria-label="Message"]:visible').fill('What is in it?'); await one.locator('textarea[aria-label="Message"]:visible').press('Enter');
        await one.locator('[data-role="assistant"]').first().waitFor(); await one.waitForTimeout(800);
        const sent = await one.evaluate(() => decodeURIComponent(location.hash.slice(7)));
        check(sent === id && (await held(one)) === null, `${at}: the first one sent that chat`);
        if (asleep) await cdp.send('Page.setWebLifecycleState', { state: 'active' });
        await two.bringToFront(); await two.evaluate((x) => { location.hash = `#/chat/${x}`; }, id);
        await two.locator('[data-role="user"]', { hasText: 'What is in it?' }).first().waitFor(); await two.waitForTimeout(400);
        const x = two.locator('button[aria-label="Remove soup.txt"]');
        if (!asleep) check((await chips(two).count()) === 0, `${at}: the files are not on its message box any more`);
        if (await x.count()) { await x.click(); await two.waitForTimeout(700); }
        const files = ((await (await ctx.request.get(`${base}/api/chats/${encodeURIComponent(id)}/context`)).json()).project?.files ?? []).length;
        check(files === 2, `${at}: both files of the sent message are still at the server (${files})`);
        check((await held(two)) === null && (await chips(two).count()) === 0, `${at}: nothing is held, nothing on the message box`);
        await two.getByRole('button', { name: 'New chat', exact: true }).first().click(); await two.waitForTimeout(400);
        await two.locator('textarea[aria-label="Message"]:visible').fill('Another matter'); await two.locator('textarea[aria-label="Message"]:visible').press('Enter');
        await two.locator('[data-role="user"]', { hasText: 'Another matter' }).first().waitFor();
        check((await two.evaluate(() => decodeURIComponent(location.hash.slice(7)))) !== id, `${at}: the next message begins another chat`);
      } catch (e) { check(false, `${at}: ${String(e.message).split('\n')[0]}`); } finally { await ctx.close(); }
    }));
  } finally { server.kill(); }
}
(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_FRAMING: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const how of ['mouse', 'keyboard', 'finger']) {
      const phone = how === 'finger';
      const ctx = await browser.newContext({ viewport: phone ? { width: 390, height: 844 } : { width: 1280, height: 800 }, locale: 'en-GB', reducedMotion: 'reduce', ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${how}: page error ${e.message}`));
      const shot = async (name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${how}-${name}.png`) }); };
      await p.goto(`${BASE}/ui-v2.html#/chat`); await p.locator('textarea[aria-label="Message"]').waitFor({ timeout: 15000 });
      if (phone) { await p.locator('[data-phone-tab="classic"]').tap(); await p.locator('[role="dialog"][data-phone-menu]').waitFor(); await p.waitForTimeout(400); }
      const row = p.locator('[data-chat-row]:visible').first(); await row.waitFor();
      const id = await row.getAttribute('data-chat-row');
      const more = row.locator('[data-row-menu]');
      const rename = p.getByRole('menuitem', { name: 'Rename' });
      if (how === 'mouse') { await row.hover(); await more.click(); await rename.click(); } else if (phone) { await more.tap(); await rename.tap(); } else { await more.focus(); await p.keyboard.press('Enter'); await rename.waitFor(); await rename.focus(); await p.keyboard.press('Enter'); }
      await p.waitForTimeout(400);
      check((await p.evaluate(() => document.activeElement?.getAttribute('aria-label'))) === 'Chat name', `${how}: the cursor is in the name`);
      await p.keyboard.type(`Named by ${how}`); await shot('rename'); await p.keyboard.press('Enter'); await p.waitForTimeout(300);
      check((await p.locator(`[data-chat-row="${id}"]:visible`).innerText()).includes(`Named by ${how}`), `${how}: what was typed is the new name`);
      if (how === 'mouse') {
        await p.locator('input[type="file"]').first().setInputFiles({ name: 'soup.txt', mimeType: 'text/plain', buffer: Buffer.from('leeks') });
        const chip = p.locator('[aria-label="Files attached to your message"]'); await chip.waitFor({ timeout: 15000 });
        await p.reload(); await p.locator('textarea[aria-label="Message"]').waitFor(); await p.waitForTimeout(800); await shot('kept');
        check((await chip.count()) === 1 && (await chip.innerText()).includes('soup.txt'), 'the file is still on the new chat after a reload');
      }
      if (how !== 'keyboard') {
        // The filing suggestion: after the answer, on its line, all of it readable, nothing sideways.
        await p.goto('about:blank'); await p.goto(`${BASE}/ui-v2.html#/chat`); await p.locator('textarea[aria-label="Message"]').fill('Which shares does the server have?');
        await p.locator('button[aria-label="Send"]').click();
        const line = p.locator('section[aria-label="Suggested project and tags"]'); await line.waitFor({ timeout: 20000 }); await p.waitForTimeout(600); await shot('filing');
        const m = await p.evaluate(() => { const l = document.querySelector('section[aria-label="Suggested project and tags"]'); const a = document.querySelector('[data-role="assistant"]'); return { after: !!(a.compareDocumentPosition(l) & 4), h: Math.round(l.getBoundingClientRect().height), cut: [...l.querySelectorAll('p, button')].some((e) => !e.classList.contains('sr-only') && e.scrollWidth > e.clientWidth + 1), small: [...l.querySelectorAll('button')].filter((b) => b.getBoundingClientRect().height < 43.5).length, side: document.documentElement.scrollWidth - innerWidth }; });
        check(m.after && m.h < (phone ? 90 : 40) && !m.cut && m.side <= 0 && (!phone || m.small === 0), `${how}: the suggestion is a quiet line after the answer (${JSON.stringify(m)})`);
        await line.getByRole('button', { name: 'Edit' }).click(); await p.waitForTimeout(200); await shot('filing-edit');
      }
      await ctx.close();
    }
    await Promise.all([sentIsSent(browser), twoTabs(browser)]);
  } catch (e) { check(false, `stopped: ${e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})();
