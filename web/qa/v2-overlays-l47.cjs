#!/usr/bin/env node
// L47 mobile and landscape sweep. Playwright against the built app and the synthetic stub server: on a phone held sideways (568x320), on an upright
// phone, a touch tablet and two desktop screens, every dialog and sheet fits with Close on it, and keeps it there when the content is far taller than the screen;
// bottom drawers fit too; on the phone held sideways the empty chat's composer is fully above the bottom bar and a deep link does not push the app frame.
//   npm run build && QA_SHOTS=<dir> node qa/v2-overlays-l47.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS ? path.join(process.env.QA_SHOTS, 'overlays') : '';
const PORT = Number(process.env.QA_PORT || 4749);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const UA = 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1';

/** A phone opens the engine by the light in its bar; a computer by the shortcut (its button is in the Settings window). */
const openEngine = async (p) => { const light = p.locator('[data-engine-entry] button'); if (await light.count()) await light.first().click(); else await p.keyboard.press('Control+Shift+E'); };
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

const button = (name) => async (p) => p.getByRole('button', { name, exact: typeof name === 'string' }).filter({ visible: true }).first().click();
const menu = (trigger, item) => async (p) => { await button(trigger)(p); await p.getByRole('menuitem', { name: item }).click(); };
const more = (tile) => async (p) => { await p.locator('nav[data-phone-tabs] button').last().click(); if (tile) await p.locator('[data-slot="drawer-content"]').getByRole('button', { name: tile }).first().click(); };

// Noevia's own workflows are off on the test server: the page is told they are on, with none saved yet.
const withWorkflows = async (p) => {
  await p.route('**/api/features', async (r) => { const res = await r.fetch(); const j = await res.json(); await r.fulfill({ response: res, json: { ...j, flags: { ...j.flags, nativeWorkflows: true } } }); });
  await p.route(/\/api\/flows([/?]|$)/, (r) => r.fulfill({ json: r.request().url().includes('/runs') ? { runs: [] } : { flows: [] } }));
};

const PHONES = [[568, 320], [390, 844]];
const DESKTOPS = [[1280, 720], [1440, 900]];
const DIALOG_SIZES = [...PHONES, [820, 1180], ...DESKTOPS];
// [name, address, what opens it, kind, sizes (default: all five for a dialog, the phones for a drawer), set-up before the page loads]
const CASES = [
  ['command palette', '#/chat', async (p) => p.keyboard.press('Control+k'), 'dialog'],
  ['new project', '#/projects', button(/^New project$/), 'dialog'],
  ['diary new file', '#/diary/files', button('New file'), 'dialog'],
  ['diary trash', '#/diary/files', button('Trash'), 'dialog'],
  ['diary import and export', '#/diary/files', button('Import or export'), 'dialog'],
  ['add provider', '#/ai', button(/Add provider/), 'dialog'],
  ['subscription sign-in', '#/settings/providers', async (p) => p.locator('[data-cli-signin]').filter({ visible: true }).first().click(), 'dialog'],
  ['new assistant', '#/assistants', button(/New assistant/), 'dialog'],
  ['new space', '#/spaces', button(/New Space/), 'dialog'],
  ['file preview', '#/projects/proj-qa1', async (p) => p.locator('[data-file-preview]').filter({ visible: true }).first().click(), 'dialog'],
  ['workflow templates', '#/agents/workflows', async (p) => p.locator('[data-flows-starters-open]').click(), 'dialog', undefined, withWorkflows],
  ['settings modal', '#/settings', async () => {}, 'dialog', [[820, 1180], ...DESKTOPS]],
  ['run panel sheet', '#/agents', button(/^Show /), 'sheet', [[900, 320], [820, 1180]]],
  ['engine sheet', '#/chat', async (p) => openEngine(p), 'sheet', DESKTOPS],
  ['more drawer', '#/chat', more(), 'drawer'],
  ['tools drawer', '#/chat', button('Tools'), 'drawer'],
  ['engine drawer', '#/chat', async (p) => { await more()(p); await p.locator('[data-more-engine]').click(); }, 'drawer'],
  ['diary calendar drawer', '#/diary', button(/This month/), 'drawer'],
];

// Far more content than any screen holds, then scroll to the end of it.
const tallInside = (kind) => {
  const e = [...document.querySelectorAll(kind === 'sheet' ? '[data-slot="sheet-content"]' : '[data-slot="dialog-content"]')].at(-1);
  if (e.matches('.palette')) return;
  // A sheet or dialog that places its own Close (the engine drawer, Settings) also owns its scroller: the content grows inside that one.
  const own = !e.querySelector('[data-slot="sheet-close"], [data-slot="dialog-close-pin"]');
  const into = own ? [...e.querySelectorAll('*')].find((c) => /(auto|scroll)/.test(getComputedStyle(c).overflowY)) ?? e : e;
  const tall = document.createElement('div'); tall.style.height = '1200px'; tall.style.flexShrink = '0'; tall.textContent = 'tall'; into.appendChild(tall);
  into.scrollTop = into.scrollHeight;
};

const measure = (p, kind) => p.evaluate((kind) => {
  const sel = { dialog: '[data-slot="dialog-content"]', sheet: '[data-slot="sheet-content"]', drawer: '[data-slot="drawer-content"]', alert: '[data-slot="alert-dialog-content"]' }[kind];
  const e = [...document.querySelectorAll(sel)].at(-1);
  if (!e) return null;
  const box = (n) => { if (!n) return null; const r = n.getBoundingClientRect(); const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); return { l: Math.round(r.left), t: Math.round(r.top), r: Math.round(r.right), b: Math.round(r.bottom), inside: r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1, hit: !!hit && (n === hit || n.contains(hit)) }; };
  const title = e.querySelector('h1,h2');
  const header = e.querySelector('[data-slot="dialog-header"]');
  return { box: box(e), close: box(e.querySelector('[data-slot="dialog-close"], [data-slot="sheet-close"], [data-engine-drawer-close]')), title: header && title ? box(title) : null, scrolls: e.scrollHeight > e.clientHeight + 1 };
}, kind);

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_CLI_RUNNER: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_ROLES: '1', QA_SLOTS: '1' }, stdio: ['ignore', 'ignore', 'inherit'] });
  let browser;
  try {
    const base = `http://127.0.0.1:${PORT}`;
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });
    const open = async ([w, h], tablet = false) => {
      const touch = w < 1000 || (tablet && w === 1180);
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, reducedMotion: 'reduce', ...(touch ? { isMobile: true, hasTouch: true, deviceScaleFactor: 2, userAgent: UA } : {}) });
      const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      if (login.status() !== 200) throw new Error(`login ${login.status()}`);
      const p = await ctx.newPage(); p.setDefaultTimeout(6000);
      return { ctx, p };
    };

    for (const [name, hash, act, kind, sizes = kind === 'drawer' ? PHONES : DIALOG_SIZES, before] of CASES) for (const size of sizes) {
      const { ctx, p } = await open(size);
      const at = `${size.join('x')} ${name}`;
      try {
        if (before) await before(p);
        await p.goto(`${base}/ui-v2.html${hash}`); await p.waitForTimeout(800);
        await act(p); await p.waitForTimeout(600);
        let m = await measure(p, kind);
        check(!!m, `${at}: opens`);
        if (!m) continue;
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `${name.replace(/ /g, '-')}-${size.join('x')}.png`) });
        check(m.box.inside, `${at}: fits the screen (${JSON.stringify(m.box)})`);
        if (kind === 'drawer') continue;
        if (kind !== 'alert') check(!!m.close && m.close.inside && m.close.hit, `${at}: Close is on screen and on top (${JSON.stringify(m.close)})`);
        // Far more content than any screen holds, then scroll to the end of it: Close and the heading must not move away.
        await p.evaluate(tallInside, kind);
        await p.waitForTimeout(200);
        m = await measure(p, kind);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `${name.replace(/ /g, '-')}-${size.join('x')}-scrolled.png`) });
        check(m.box.inside, `${at}: still fits with tall content`);
        check(!!m.close && m.close.inside && m.close.hit, `${at}: Close stays put after scrolling to the end (${JSON.stringify(m.close)})`);
        if (m.title) check(m.title.inside && m.title.hit, `${at}: the heading stays put (${JSON.stringify(m.title)})`);
      } catch (err) { check(false, `${at}: ${err.message.split('\n')[0]}`); }
      finally { await ctx.close(); }
    }

    // An on-screen keyboard (the visible height the app is told) with a notch and a home bar: the whole dialog or sheet stays between them, Close
    // included, and after scrolling to the end too. [name, address, opener, kind, size, visible height, [top inset, bottom inset]]
    const settingsUp = async () => {};
    const KEYBOARD = [
      ['new project', '#/projects', button(/^New project$/), 'dialog', [390, 844], 480, [47, 34]],
      ['new project', '#/projects', button(/^New project$/), 'dialog', [820, 1180], 760, [24, 20]],
      ['command palette', '#/chat', async (p) => p.keyboard.press('Control+k'), 'dialog', [390, 844], 480, [47, 34]],
      ['command palette', '#/chat', async (p) => p.keyboard.press('Control+k'), 'dialog', [820, 1180], 560, [24, 20]],
      ['settings modal', '#/settings', settingsUp, 'dialog', [820, 1180], 760, [24, 20]],
      ['settings modal', '#/settings', settingsUp, 'dialog', [1180, 820], 420, [24, 20]],
      ['run panel sheet', '#/agents', button(/^Show /), 'sheet', [820, 1180], 760, [24, 20]],
    ];
    for (const [name, hash, act, kind, size, visible, [top, bottom]] of KEYBOARD) {
      const { ctx, p } = await open(size, true);
      const at = `${size.join('x')} ${name}, keyboard up`;
      try {
        const cdp = await ctx.newCDPSession(p);
        await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets: { top, bottom, left: 0, right: 0 } });
        await p.goto(`${base}/ui-v2.html${hash}`); await p.waitForTimeout(900);
        await act(p); await p.waitForTimeout(500);
        await p.evaluate((v) => { document.documentElement.style.setProperty('--visible-viewport-height', `${v}px`); document.documentElement.style.setProperty('--visible-viewport-top', '0px'); }, visible);
        await p.waitForTimeout(400);
        const between = (b) => !!b && b.t >= top - 1 && b.b <= visible + 1;
        let m = await measure(p, kind);
        const sheetBox = kind === 'sheet' ? !!m && m.box.t >= -1 && m.box.b <= visible + 1 : between(m?.box);
        check(sheetBox, `${at}: stays on the visible screen (${JSON.stringify(m?.box)}, ${top}..${visible})`);
        check(between(m?.close) && m.close.hit, `${at}: Close is below the notch and above the keyboard (${JSON.stringify(m?.close)})`);
        if (size[0] < 1000 || size[0] === 1180) check(m.close.r - m.close.l >= 44 && m.close.b - m.close.t >= 44, `${at}: Close is at least 44px for a finger (${m.close.r - m.close.l}x${m.close.b - m.close.t})`);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `keyboard-${name.replace(/ /g, '-')}-${size.join('x')}.png`) });
        if (name !== 'command palette') {
          await p.evaluate(tallInside, kind); await p.waitForTimeout(200);
          m = await measure(p, kind);
          check(between(m?.close) && m.close.hit, `${at}: Close stays there after scrolling to the end (${JSON.stringify(m?.close)})`);
          if (m.title) check(between(m.title) && m.title.hit, `${at}: the heading stays below the notch (${JSON.stringify(m.title)})`);
        }
      } catch (err) { check(false, `${at}: ${err.message.split('\n')[0]}`); }
      finally { await ctx.close(); }
    }

    // Going back up a long dialog with Shift+Tab: no field may come to rest hidden behind the pinned heading.
    for (const size of [PHONES[0], PHONES[1]]) {
      const { ctx, p } = await open(size);
      const at = `${size.join('x')} new project`;
      try {
        await p.goto(`${base}/ui-v2.html#/projects`); await p.waitForTimeout(900);
        await button(/^New project$/)(p); await p.waitForTimeout(500);
        await p.evaluate(() => {
          const e = document.querySelector('[data-slot="dialog-content"]');
          for (let i = 0; i < 12; i++) { const f = document.createElement('input'); f.setAttribute('aria-label', `extra ${i}`); f.style.flexShrink = '0'; f.style.height = '44px'; e.appendChild(f); }
          [...e.querySelectorAll('input')].at(-1).focus();
        });
        const hidden = [];
        for (let i = 0; i < 12; i++) {
          await p.keyboard.press('Shift+Tab'); await p.waitForTimeout(60);
          const bad = await p.evaluate(() => {
            const f = document.activeElement; const head = document.querySelector('[data-slot="dialog-header"]');
            if (!f.matches('input,textarea')) return null;
            return f.getBoundingClientRect().top < head.getBoundingClientRect().bottom - 1 ? f.getAttribute('aria-label') || f.name || f.tagName : null;
          });
          if (bad) hidden.push(bad);
        }
        check(!hidden.length, `${at}: Shift+Tab never leaves a field under the heading (${hidden.join(', ') || 'none'})`);
      } catch (err) { check(false, `${at}: ${err.message.split('\n')[0]}`); }
      finally { await ctx.close(); }
    }

    // The empty chat: every composer button is above the bottom bar and tappable.
    {
      const { ctx, p } = await open(PHONES[0]);
      await p.goto(`${base}/ui-v2.html#/chat`); await p.waitForTimeout(1000);
      const bar = await p.locator('nav[data-phone-tabs]').boundingBox();
      for (const name of ['Attach files or pictures', 'Tools', 'Send']) {
        const b = await p.getByRole('button', { name, exact: true }).first().boundingBox();
        check(!!b && b.y + b.height <= bar.y + 1, `568x320 chat: ${name} sits above the bottom bar (${b && Math.round(b.y + b.height)} <= ${Math.round(bar.y)})`);
      }
      const tabs = await p.locator('nav[data-phone-tabs] button').evaluateAll((els) => els.map((e) => Math.round(e.getBoundingClientRect().height)));
      check(tabs.every((h) => h >= 44), `568x320 bottom bar: targets stay 44px (${tabs.join(',')})`);
      if (SHOTS) await p.screenshot({ path: path.join(SHOTS, 'chat-empty.png') });
      // A conversation must keep room to read: the bars and the message box leave at least 120 of the 320px.
      await p.goto(`${base}/ui-v2.html#/chat/qa-c1`); await p.waitForTimeout(1200);
      const room = await p.evaluate(() => Math.round(document.querySelector('.composer').getBoundingClientRect().top - document.querySelector('.top').getBoundingClientRect().bottom));
      check(room >= 120, `568x320 conversation: room left to read (${room}px)`);
      if (SHOTS) await p.screenshot({ path: path.join(SHOTS, 'chat-conversation.png') });
      // The diary's month picker: all twelve months can be tapped without scrolling.
      await p.goto(`${base}/ui-v2.html#/diary`); await p.waitForTimeout(1200);
      try {
        await p.locator('.journal-heading').click(); await p.waitForTimeout(500);
        const months = await p.locator('.journal-months button').evaluateAll((els) => els.map((e) => { const r = e.getBoundingClientRect(); const box = e.closest('.journal-picker').getBoundingClientRect(); return r.top >= box.top - 1 && r.bottom <= box.bottom + 1 && r.top >= -1 && r.bottom <= innerHeight + 1 && r.height >= 44; }));
        check(months.length === 12 && months.every(Boolean), `568x320 diary month picker: all twelve months are on screen (${months.filter(Boolean).length}/${months.length})`);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, 'diary-month-picker.png') });
        await p.keyboard.press('Escape');
      } catch (err) { check(false, `568x320 diary month picker: ${err.message.split('\n')[0]}`); }
      // Opening a section by address must scroll the page, not the app frame.
      await p.goto(`${base}/ui-v2.html#/ai`); await p.waitForTimeout(1500);
      const frame = await p.evaluate(() => ({ bar: Math.round(innerHeight - document.querySelector('nav[data-phone-tabs]').getBoundingClientRect().bottom), top: Math.round(document.querySelector('.top').getBoundingClientRect().top) }));
      check(Math.abs(frame.bar) <= 1 && frame.top === 0, `568x320 #/ai: the app frame stays put (${JSON.stringify(frame)})`);
      if (SHOTS) await p.screenshot({ path: path.join(SHOTS, 'models-link.png') });
      await ctx.close();
    }
  } catch (err) { check(false, err.stack || String(err)); }
  finally { if (browser) await browser.close(); server.kill(); }
  console.log(failed ? `${failed} FAILED` : 'ALL PASS');
  process.exit(failed ? 1 : 0);
})();
