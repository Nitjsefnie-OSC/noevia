#!/usr/bin/env node
// Replies from the person's own sign-ins, in a real browser against v2-stub-server.cjs with a made-up chat: who signed them, no memory figures of the home model,
// the line at the newest one; and the model menu, which must be solid from its first frame. QA_SHOTS=<dir> saves pictures.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
const account = (label, provider, model) => ({ kind: 'account', label, provider, model });
const stats = { promptTokens: 50, completionTokens: 6, totalTokens: 56, tokensPerSecond: 21.4, elapsedMs: 3500, firstTokenSeconds: 2.6 };
const HISTORY = [
  { role: 'user', content: 'Name one planet with rings.' },
  { role: 'assistant', content: 'Saturn. Its rings are mostly ice, with some rock and dust.', model: 'gpt-6.3-astra', answeredBy: account('ChatGPT', 'codex-cli', 'gpt-6.3-astra'), stats },
  { role: 'user', content: 'And one without?' },
  { role: 'assistant', content: 'Mars has no rings today. One of its moons may break apart into a ring in the far future.', model: 'opus', answeredBy: account('Claude', 'claude-cli', 'claude-opus-5-5'), stats },
];
const METER = { historyCount: 2, model: 'Synth', limit: 32768, limitSource: 'x', used: 56, reserve: 0, safety: 0, threshold: 28000, parts: [], compactedAt: null, covered: 0, updatedAt: 5 };

(async () => {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_PER_CHAT_MODEL: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* wait */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const [where, viewport, scheme] of [['computer', { width: 1169, height: 800 }, 'dark'], ['computer', { width: 1440, height: 900 }, 'light'], ['phone', { width: 390, height: 844 }, 'dark'], ['phone', { width: 390, height: 844 }, 'light']]) {
      const phone = where === 'phone';
      const label = `${where} ${scheme}`;
      const ctx = await browser.newContext({ viewport, colorScheme: scheme, hasTouch: phone, isMobile: phone });
      const p = await ctx.newPage();
      const errors = [];
      p.on('pageerror', (e) => errors.push(e.message));
      await p.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* private mode */ } }, scheme);
      await p.route(/\/api\/chats\/[^/]+\/history/, (r) => (r.request().method() === 'GET' ? r.fulfill({ json: { history: HISTORY, revision: 'r1' } }) : r.continue()));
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
      if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `reply-${where}-${scheme}.png`) }); }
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
      check(errors.length === 0, `${label}: no page error ${errors.join(' ')}`);
      await ctx.close();
    }
  } finally { await browser.close(); child.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.log(`FAIL: ${e.stack}`); process.exit(1); });
