#!/usr/bin/env node
// Playwright check + pictures of the approval card (components/ApprovalCard.tsx) where people meet it: a chat and the Agents page. (Code asks
// with its own question, in the place of the box: v2-code-tab.cjs.)
// Synthetic data. 1280x800, 390x844 touch and 844x390 touch; dark, true black and light. Checks: the amber look is there, the action is whole and
// uncovered, Approve and Deny are in view with it, 44 px on a phone, nothing sideways, and a preset cannot recolour it.
//   npm run build && QA_SHOTS=<dir> node qa/v2-approval-card.cjs
'use strict';
const { steady } = require('./steady.cjs');
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const BEFORE = process.env.QA_BEFORE === '1'; // pictures of a build from before the card, no checks
let failed = 0;
const check = (ok, m, seen) => { if (BEFORE) return; if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };

const PENDING = [
  { id: 'qa-ap-1', kind: 'write', card: { id: 'qa-ap-1', name: 'write_file', targetKind: 'drive', target: 'Trips/spring-walk.md', args: JSON.stringify({ path: 'Trips/spring-walk.md', content: '# Spring walk\n\nTake the ridge path before the train.\nBring water and the small map.' }) } },
];
const ONCE = [
  { id: 'qa-ap-2', kind: 'write', card: { id: 'qa-ap-2', name: 'write_file', targetKind: 'drive', target: 'Notes/packing-list.md', once: true, args: JSON.stringify({ path: 'Notes/packing-list.md', content: 'Map, water, tickets' }), provenance: [{ source: 'a web page', field: 'content' }] } },
];

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const VIEWS = [[1280, 800, false, 'dark'], [390, 844, true, 'black'], [390, 844, true, 'light'], [1280, 800, false, 'light'], [844, 390, true, 'black']];
    for (const [w, h, phone, theme] of VIEWS) {
      const at = `${w}-${theme}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: theme === 'light' ? 'light' : 'dark', deviceScaleFactor: phone ? 2 : 1, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      let pending = PENDING;
      const answers = [];
      await p.route(/\/api\/tool-approvals(\?|\/|$)/, async (route) => {
        if (route.request().method() === 'POST') { answers.push(route.request().postDataJSON()); pending = []; await route.fulfill({ json: { ok: true } }); return; }
        await route.fulfill({ json: { pending } });
      });
      // Only a chat whose last word is the person's own can be waiting on a question.
      await p.route(/\/api\/chats\/qa-c[12]\/history/, async (route) => (route.request().method() === 'GET' ? route.fulfill({ json: { history: [{ role: 'user', content: 'Save this for me, please.' }], revision: 'qa-r1' } }) : route.fulfill({ json: { ok: true, revision: 'qa-r1' } })));
      const dress = () => p.evaluate((t) => { const d = document.documentElement.dataset; d.theme = t === 'light' ? 'light' : 'dark'; if (t === 'black') d.oled = 'on'; else delete d.oled; }, theme);
      const look = async (what, scope, name) => {
        await dress();
        const card = p.locator(BEFORE ? scope.before : scope.now).first();
        await card.waitFor({ state: 'visible', timeout: 15000 });
        await card.evaluate((el) => el.scrollIntoView({ block: 'center' }));
        await p.waitForTimeout(350);
        await shot(p, `${name}-${at}`);
        if (BEFORE) return;
        const m = await card.evaluate((el) => {
          const cs = getComputedStyle(el); const box = el.getBoundingClientRect();
          const cut = [...el.querySelectorAll('*')].filter((x) => !x.closest('svg') && x.scrollWidth > x.clientWidth + 1 && getComputedStyle(x).overflowX !== 'visible' && x.clientWidth > 0).map((x) => x.tagName);
          return { bg: cs.backgroundColor, edge: cs.borderLeftWidth, buttons: [...el.querySelectorAll('button')].map((b) => ({ t: b.textContent.trim(), h: Math.round(b.getBoundingClientRect().height) })), cut, right: Math.round(box.right), side: document.documentElement.scrollWidth - document.documentElement.clientWidth, words: el.innerText };
        });
        check(/^rgb\(/.test(m.bg) && m.edge === '3px', `${at} ${what}: solid card with the amber edge (${m.bg}, ${m.edge})`);
        check(m.words.includes('Approval needed'), `${at} ${what}: says "Approval needed"`);
        check(m.side <= 0 && m.right <= w && m.cut.length === 0, `${at} ${what}: nothing cut or sideways (${JSON.stringify({ side: m.side, right: m.right, cut: m.cut })})`);
        check(m.buttons.length >= 2 && (!phone || m.buttons.every((b) => b.h >= 44)), `${at} ${what}: the answers are big enough to tap (${JSON.stringify(m.buttons)})`);
        const same = await card.evaluate((el) => { const root = document.documentElement; const was = root.dataset.preset; const a = getComputedStyle(el).backgroundColor; root.dataset.preset = 'cobalt'; const b = getComputedStyle(el).backgroundColor; if (was) root.dataset.preset = was; else delete root.dataset.preset; return a === b; });
        check(same, `${at} ${what}: a preset does not recolour it`);
      };
      const CHAT = { now: '[data-approval="open"]', before: 'section[aria-label="Waiting for your answer"]' };
      await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`); await look('chat', CHAT, 'chat');
      if (!BEFORE) {
        const deny = p.getByRole('button', { name: 'Deny', exact: true }).first();
        await steady(deny); await (phone ? deny.tap() : deny.click());
        await p.locator('[data-approval="open"]').first().waitFor({ state: 'detached', timeout: 5000 });
        check(answers.length === 1 && answers[0].decision === 'deny', `${at} chat: Deny sends one answer and the amber goes`);
      }
      pending = [{ ...ONCE[0], id: 'qa-ap-3', card: { ...ONCE[0].card, id: 'qa-ap-3', provenance: undefined, args: JSON.stringify({ path: 'Notes/long.md', content: Array.from({ length: 120 }, (_, i) => `Line ${i + 1} of a long note`).join('\n'), overwrite: 'true', append: true, tag: '' }) } }];
      await p.goto(`${BASE}/ui-v2.html#/chat/qa-c2`); await look('chat, long', CHAT, 'chat-long');
      if (!BEFORE) {
        const rest = p.locator('[data-approval-show-all]').first(); await rest.evaluate((el) => el.scrollIntoView({ block: 'center' })); await shot(p, `chat-rest-${at}`);
        await rest.evaluate((el) => el.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true, cancelable: true }))); // he left the end: the chat doesn't follow it
        await (phone ? rest.tap() : rest.click()); check((await p.locator('[data-approval-call]').innerText()).includes('Line 120 of a long note'), `${at} chat, long: Show all shows the last line`);
        // All of it is open now and its end is far below: nothing allows until that was in view, and then not for a press that came too early.
        const allow = p.locator('[data-approval="open"] button', { hasText: /^(Approve|Allow once)$/ }).first(), way = p.locator('[data-approval="open"] [data-question-more]');
        const endThere = () => p.evaluate(() => { const e = document.querySelector('[data-request-end]').getBoundingClientRect(); const hit = document.elementFromPoint(e.left + e.width / 2, e.top - 4); return e.bottom <= innerHeight + 1 && !!hit && !hit.closest('.dock, .composer'); });
        await p.locator('[data-request-start]').evaluate((el) => el.scrollIntoView({ block: 'start' })); await p.waitForTimeout(500);
        check(await allow.isDisabled() && await way.count() === 1, `${at} chat, long: opened, and its end is below: nothing allows, and a line says so`);
        await shot(p, `chat-goes-on-${at}`);
        await way.focus(); await p.keyboard.press('Enter');
        await p.waitForFunction(() => !document.querySelector('[data-approval="open"] [data-question-more]'), null, { timeout: 5000 }).catch(() => {});
        const now = { line: await way.count() ? await way.textContent() : null, allow: await allow.isEnabled(), end: await p.evaluate(() => { const r = document.querySelector('[data-request-end]').getBoundingClientRect(), hit = document.elementFromPoint(r.left + r.width / 2, r.top - 4); return { bottom: Math.round(r.bottom), page: innerHeight, on: hit && `${hit.tagName} ${hit.textContent.trim().slice(0, 40)}` }; }) };
        check(now.allow && await endThere(), `${at} chat, long: Enter on that line leads to the end, uncovered, and then it can be allowed`, now);
        const sent = answers.length;
        await allow.evaluate((b) => b.click()); await p.waitForTimeout(100);
        check(answers.length === sent, `${at} chat, long: a press in the moment it comes on is no answer`);
        await p.locator('[data-approval-call]').evaluate((el) => el.scrollIntoView({ block: 'start' })); await p.waitForTimeout(400);
        check(await allow.isEnabled(), `${at} chat, long: scrolling up again takes nothing back`);
        await p.setViewportSize({ width: h, height: w }); await p.waitForTimeout(500);
        check(await allow.isDisabled(), `${at} chat, long: turned, both are asked for anew`);
        await p.setViewportSize({ width: w, height: h }); await p.waitForTimeout(500);
        for (let i = 0; i < 4 && await way.count(); i += 1) { await way.focus(); await p.keyboard.press('Enter'); await p.waitForTimeout(500); } // to its end, and to its beginning
        await steady(allow); await (phone ? allow.tap() : allow.click()); await p.waitForTimeout(200);
        check(answers.length === sent + 1 && answers[sent].decision === 'approve', `${at} chat, long: after it stood still one press is one answer`);
        await p.goto(`${BASE}/ui-v2.html#/agents`);
      }
      pending = ONCE;
      await p.goto(`${BASE}/ui-v2.html#/chat/qa-c2`); await look('chat, asked every time', CHAT, 'chat-once');
      await p.goto(`${BASE}/ui-v2.html#/agents`); await look('agents', { now: '[data-approval="open"]', before: '[data-feed-card="approval"], .needs-row-approval' }, 'agents');
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-approval-card: all checks passed');
  process.exit(failed ? 1 : 0);
})();
