#!/usr/bin/env node
// Replies from the person's own sign-ins, in a real browser against v2-stub-server.cjs with a made-up chat: who signed them, no memory figures of the home model,
// the line at the newest one; and the model menu, which must be solid from its first frame. QA_SHOTS=<dir> saves pictures.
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
const account = (label, provider, model) => ({ kind: 'account', label, provider, model });
const stats = { promptTokens: 50, completionTokens: 6, totalTokens: 56, tokensPerSecond: 21.4, elapsedMs: 3500, firstTokenSeconds: 2.6 };
const HISTORY = [
  { role: 'user', content: 'Name one planet with rings.' },
  { role: 'assistant', content: 'Saturn. Its rings are mostly ice, with some rock and dust.', model: 'gpt-6.3-astra', answeredBy: account('ChatGPT', 'codex-cli', 'gpt-6.3-astra'), stats },
  { role: 'user', content: 'And one without?' },
  { role: 'assistant', content: 'Mars has no rings today. One of its moons may break apart into a ring in the far future.', model: 'opus', answeredBy: account('Claude', 'claude-cli', 'claude-opus-5-5'), stats },
];
const METER = { historyCount: 2, model: 'Synth', limit: 32768, limitSource: 'x', used: 56, reserve: 0, safety: 0, threshold: 28000, parts: [], compactedAt: null, covered: 0, updatedAt: 5 };

/** An open panel lies whole on the screen, 12 px from both sides. */
async function panelFits(p, what) {
  const at = await p.evaluate(() => { const b = document.querySelector('[data-slot="popover-content"]')?.getBoundingClientRect(); return b ? { left: Math.round(b.left), right: Math.round(innerWidth - b.right) } : null; });
  check(!!at && at.left >= 12 && at.right >= 12, `${what} stays inside (${at ? `${at.left} px left, ${at.right} px right` : 'not open'})`);
}
/** It closes with a press beside it and with Escape. */
async function panelCloses(p, opener, what) {
  const open = p.locator('[data-slot="popover-content"]');
  const gone = async () => { await p.waitForTimeout(350); return (await open.count()) === 0; };
  // The empty edge beside the text: nothing there reacts by itself.
  await p.mouse.click(p.viewportSize().width - 6, 200);
  check(await gone(), `${what}: a press beside it closes it`);
  await opener.click({ timeout: 3000 }).catch(() => undefined);
  await p.waitForTimeout(350);
  const again = (await open.count()) === 1;
  await p.keyboard.press('Escape');
  check(again && await gone(), `${what}: opens again, and Escape closes it`);
}

(async () => {
  const port = takePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_PER_CHAT_MODEL: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* wait */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [where, viewport, scheme] of [['computer', { width: 1169, height: 800 }, 'dark'], ['computer', { width: 1440, height: 900 }, 'light'], ['phone', { width: 390, height: 844 }, 'dark'], ['phone', { width: 390, height: 844 }, 'light'], ['small phone', { width: 320, height: 640 }, 'dark']]) {
      const phone = where !== 'computer';
      const label = `${where} ${scheme}`;
      const ctx = await browser.newContext({ viewport, colorScheme: scheme, hasTouch: phone, isMobile: phone });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* private mode */ } }, scheme);
      await p.route(/\/api\/chats\/[^/]+\/history/, (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { history: HISTORY, revision: 'r1' } }) : r.continue()));
      // Later in the run the switch is on and the chat is on Claude: the line at the message box.
      let along = null;
      await p.route(/\/api\/cli-providers\/earlier\//, (r) => (along ? r.fulfill({ json: along }) : r.fulfill({ status: 404, json: { error: 'not found' } })));
      await p.route(/\/api\/features$/, async (r) => { const res = await r.fetch(); const v = await res.json(); if (along) v.flags = { ...v.flags, signInHistory: true, perChatModel: true }; await r.fulfill({ response: res, json: v }); });
      await p.route(/\/api\/workspace$/, async (r) => { const res = await r.fetch(); const v = await res.json(); if (along) for (const c of [...v.freeChats, ...v.projects.flatMap((x) => x.chats)]) Object.assign(c, { source: 'cli:claude-cli', model: 'opus' }); await r.fulfill({ response: res, json: v }); });
      await p.route(/\/api\/chats\/[^/]+\/context-window/, (r) => r.fulfill({ json: { meter: METER } }));
      await p.goto(`${base}/#/chat`);
      await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
      if (!await p.locator('textarea').count()) {
        const use = p.getByRole('button', { name: 'Use a password instead' });
        if (await use.count()) await use.click();
        await p.locator('input[autocomplete^="username"]').fill('qa-v2');
        await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
        await p.locator('button[type=submit]').click();
        await p.waitForTimeout(1200);
        const later = p.getByRole('button', { name: 'Set up later' });
        if (await later.count()) await later.click();
      }
      const chatId = await p.evaluate(async () => { const w = await (await fetch('/api/workspace')).json(); return (w.freeChats[0] ?? w.projects.flatMap((x) => x.chats)[0]).id; });
      await p.goto(`${base}/#/chat/${chatId}`);
      await p.locator('[data-account-reply]').nth(1).waitFor({ timeout: 8000 }).catch(() => undefined);
      await p.waitForTimeout(500);
      const names = await p.locator('[data-account-reply]').allInnerTexts();
      check(names.length === 2 && /ChatGPT · GPT-6\.3-Astra/.test(names[0]) && /Claude Opus 5\.5/.test(names[1]), `${label}: each reply says who wrote it (${names.map((n) => n.replace(/\s+/g, ' ')).join(' | ')})`);
      check(await p.locator('[data-account-fresh]').count() === 1, `${label}: one line, at the newest reply`);
      check(await p.locator('[data-context-meter]').count() === 0, `${label}: no memory gauge`);
      check(!/32,768/.test(await p.locator('body').innerText()), `${label}: no figure of the home model`);
      check(await p.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth), `${label}: nothing sticks out sideways`);
      if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `reply-${where.replace(' ', '-')}-${scheme}.png`) }); }
      if (phone) {
        const info = p.locator('[data-reply-actions] button[aria-label="Reply details"]').last();
        await info.click({ timeout: 3000 }).catch(() => undefined);
        await p.waitForTimeout(350);
        await panelFits(p, `${label}: the details of a reply`);
        await panelCloses(p, info, `${label}: the details of a reply`);
      }
      if (!phone) {
        const line = p.locator('button[data-reply-line]').last();
        const whole = await line.innerText().catch(() => '');
        await line.click({ timeout: 3000 }).catch(() => undefined);
        const shown = await p.locator('[data-slot="popover-content"]').innerText({ timeout: 3000 }).catch(() => '');
        check(!!whole && shown === whole, `${label}: a press on the line under a reply shows all of it (${shown})`);
        await p.keyboard.press('Escape');
        await p.waitForTimeout(300);
        // Every frame while the menu opens: how much of the page its own layer lets through.
        const frames = await p.evaluate(() => new Promise((done) => {
          const seen = [];
          const until = performance.now() + 700;
          const look = () => {
            const el = document.querySelector('.model-picker-pop');
            if (el) { const s = getComputedStyle(el); seen.push({ opacity: Number(s.opacity), background: s.backgroundColor }); }
            if (performance.now() < until) requestAnimationFrame(look); else done(seen);
          };
          document.querySelector('button[aria-label^="Model "]').click();
          look();
        }));
        const clear = frames.filter((f) => f.opacity < 1 || /\/ 0?\.\d+\)|rgba\(.*, 0?\.?\d*\)$|transparent/.test(f.background));
        check(frames.length > 5 && clear.length === 0, `${label}: the menu is solid in all ${frames.length} frames (${clear.length} let the page through${clear[0] ? `, the first at ${clear[0].opacity} ${clear[0].background}` : ''})`);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `menu-${where}-${scheme}.png`) });
      }
      check(await p.locator('[data-account-earlier]').count() === 0, `${label}: no line at the box while the switch is off`);
      for (const [name, numbers, words] of [
        ['some', { state: 'ok', sent: 12, total: 15, tooOld: 2, unproven: 1, from: ['claude', 'codex'] }, /reads 12 of your 15 earlier questions/],
        ['none', { state: 'alone', sent: 0, total: 0, tooOld: 0, unproven: 0, from: [] }, /Only this message goes along/],
        ['unchecked', { state: 'unchecked', sent: 0, total: 0, tooOld: 0, unproven: 0, from: [] }, /couldn’t be checked just now, so nothing from it goes/],
      ]) {
        along = numbers;
        await p.reload();
        const box = p.locator('[data-account-earlier]');
        await box.waitFor({ timeout: 10000 }).catch(() => undefined);
        const text = await box.innerText().catch(() => '');
        check(words.test(text), `${label}: ${name}: ${text.replace(/\s+/g, ' ')}`);
        const low = await box.locator('button').evaluateAll((all) => all.filter((b) => b.getBoundingClientRect().height < (matchMedia('(pointer: coarse)').matches ? 44 : 24)).length).catch(() => 9);
        check(low === 0, `${label}: ${name}: buttons are high enough`);
        if (name === 'some') { await box.locator('button').first().click({ timeout: 3000 }).catch(() => undefined); await p.waitForTimeout(350); check(await p.locator('[data-slot="popover-content"] li').count() === 3, `${label}: the press says what stays, and to whom answers go`); const free = await p.evaluate(() => { const d = document.querySelector('[data-slot="popover-content"]')?.getBoundingClientRect(); const b = document.querySelector('textarea[aria-label="Message"]').getBoundingClientRect(); return !!d && d.bottom <= b.top + 1; }); check(free, `${label}: the message box stays free under it`); await panelFits(p, `${label}: the panel over the line`); if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `panel-${where.replace(' ', '-')}-${scheme}.png`) }); await panelCloses(p, box.locator('button').first(), `${label}: the panel over the line`); }
        check(await p.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth), `${label}: ${name}: nothing sticks out sideways`);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `earlier-${name}-${where.replace(' ', '-')}-${scheme}.png`) });
      }
      check(errors.length === 0, `${label}: no page error ${errors.join(' ')}`);
      await ctx.close();
    }
  } finally { await browser.close(); child.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.log(`FAIL: ${e.stack}`); process.exit(1); });
