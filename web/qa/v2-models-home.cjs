#!/usr/bin/env node
// The Models page in a real browser, over the stub server with answers shaped like a real one's (made-up names): phone 320 (German) and 393, computer 1280,
// black and light. Checks: the sentence, four actions, six kinds and the cloud line; a kind opens; room with bars; nothing sideways; 44 px for a finger; keyboard.
//   npm run build && QA_SHOTS=<dir> node qa/v2-models-home.cjs
'use strict';
const path = require('node:path'), fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist')), SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0, passed = 0; const check = (ok, m) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const VIEWS = [{ w: 320, h: 640, phone: true, lang: 'de-DE' }, { w: 393, h: 852, phone: true }, { w: 393, h: 852, phone: true, theme: 'light' }, { w: 1280, h: 900 }, { w: 1280, h: 900, theme: 'light' }];
const GIB = 1024 ** 3, m = (name, x = {}) => ({ name, sizeGB: 5, loaded: false, labels: [], maxContext: null, suggested: false, status: 'unloaded', kind: 'chat', chatCapable: true, servable: true, missingFile: false, servedElsewhere: false, ...x });
const BRAIN = 'Synth4-35B-A3B-Unbound-v1.4-Q4_K_M', gpu = (id, used) => ({ id, kind: 'gpu', name: id, inference: true, memTotalBytes: 16 * GIB, memUsedBytes: used * GIB });
const s = (id, model, state = 'active') => ({ id, model, state, canChange: false }), h = (name, roles, state, where, usedBy) => ({ name, roles, state, where, usedBy });
const ANSWERS = {
  '/api/models/installed': [m(BRAIN, { loaded: true, status: 'loaded', kind: 'vision', labels: ['vision'] }), m('Synth4-35B-A3B-DFlash2-tap1-Q8_0', { kind: 'drafter', targetModel: BRAIN, chatCapable: false }), m('Pebble-4-26B-A4B-it-Q4_K'), m('Pebble-4-E4B-it-Q4_K'), m('Chonk-Nano-95B-A7B-Preview-MXFP4_MOE'), m('Ink-2-Mini-Unbound-v3.1-Q4_K_M'), m('Smallish5-15B-A2.5B-Q4_K_M')],
  '/api/models/assignments': { admin: true, available: true, services: [s('embedding', 'FindEmbed-2-Q8_0'), s('reranker', 'Sorter-multilingual-base'), s('decision', 'Tiny-0.8b'), s('sensitivity', 'Careful'), s('ocr', null), s('documents', null)] },
  '/api/models/helpers': { helpers: [h('Listener', ['voiceIn'], 'waiting', 'processor', ['chat', 'novie']), h('Speaker', ['voiceOut'], 'waiting', 'processor', ['novie']), h('Music listener', ['music'], 'waiting', 'mystery-board', ['novie']), h('Painter Turbo', ['draws'], 'waiting', 'cards', ['novie']), h('Way finder', ['router'], 'ready', 'AI chip', ['chat', 'novie'])] },
  '/api/engine/devices': { measuredAt: new Date().toISOString(), machines: [{ machineId: 'engine', name: 'BOX', kind: 'engine', source: 'agent', reason: null, devices: [gpu('a', 14), gpu('b', 13.900), { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 61 * GIB, memUsedBytes: 36 * GIB }] }], activity: [] },
  '/api/model-manager/overview': { modelsDir: { disk: { free: 393 * GIB, total: 916 * GIB } } },
};
async function view(browser, { w, h: tall, phone = false, theme = 'black', lang = 'en-US' }) {
  const at = `${w}-${theme}${lang === 'en-US' ? '' : '-de'}`, port = takePort(), base = `http://127.0.0.1:${port}`;
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  try {
    for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const ctx = await browser.newContext({ viewport: { width: w, height: tall }, locale: lang, colorScheme: theme === 'light' ? 'light' : 'dark', deviceScaleFactor: 2, reducedMotion: 'reduce', ...(phone ? { isMobile: true, hasTouch: true } : {}) });
    await ctx.addInitScript((t) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(t === 'light' ? 'light' : 'dark')); if (t === 'black') localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true })); } catch { /* no storage */ } }, theme);
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
    await p.route((u) => u.pathname in ANSWERS, (r) => r.fulfill({ json: ANSWERS[new URL(r.request().url()).pathname] }));
    const shot = async (n) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${at}-${n}.png`) }); } };
    const whole = async (what) => {
      const v = await p.evaluate(() => { const home = document.querySelector('[data-models-home]'); const small = [...home.querySelectorAll('button, summary')].filter((e) => { const r = e.getBoundingClientRect(); return r.width && r.height < 43.5; }).map((e) => e.textContent.trim().slice(0, 30)); return { side: Math.max(document.documentElement.scrollWidth - innerWidth, home.scrollWidth - home.clientWidth), small }; });
      check(v.side <= 1, `${at}: ${what}: nothing sideways (${v.side})`); if (phone) check(v.small.length === 0, `${at}: ${what}: 44 px for a finger ${v.small.join(', ')}`);
    };
    await p.goto(`${base}/ui-v2.html#/${phone ? 'engine' : 'settings/engine'}`); await p.locator('[data-models-home]').waitFor({ timeout: 20000 }); await p.waitForTimeout(400);
    if (theme === 'black') {
      const bg = await p.evaluate(() => getComputedStyle(document.body).backgroundColor);
      check(bg === 'rgb(0, 0, 0)', `${at}: true black stays black (${bg})`);
    }
    check(/Synth4/.test(await p.locator('.mh-hero').innerText()), `${at}: the sentence names what is loaded`);
    check(await p.locator('[data-home-act]').count() === 4 && await p.locator('[data-home-group]').count() === 7, `${at}: four actions, seven rows`); await shot('1-home'); await whole('closed');
    await p.locator('[data-home-group=hears]').click(); check(await p.locator('[data-home-role]').count() === 5, `${at}: a kind opens`); await p.locator('[data-home-group=hears]').scrollIntoViewIfNeeded(); await p.waitForTimeout(150); await shot('2-open'); await whole('a kind open');
    await p.locator('[data-home-role=voiceIn] summary').click(); check(await p.locator('[data-home-role=voiceIn] p').isVisible(), `${at}: what is this, in one sentence`);
    await p.locator('[data-home-group=hears]').click(); await p.locator('[data-home-group=talks]').click(); await p.waitForTimeout(100); await shot('3-talks'); await whole('talks open');
    await p.locator('[data-home-act=room]').click(); check(await p.locator('.mh-bar').count() === 5, `${at}: two cards, memory, drive, speed`); await p.locator('[data-home-room]').scrollIntoViewIfNeeded(); await shot('4-room'); await whole('room');
    // Novie's helpers: translated `where` (processor, cards, AI chip); unknown `where` ("mystery-board") never shown.
    if (!phone) { await p.locator('[data-home-act=novie]').focus(); await p.keyboard.press('Enter'); } else { await p.locator('[data-home-act=novie]').click(); }
    check(await p.locator('[data-home-novie] li').count() === 5, `${at}: Novie's helpers listed`);
    const novieText = await p.locator('[data-home-novie]').innerText();
    const expectedWhere = lang === 'de-DE' ? ['Prozessor', 'Grafikkarten', 'KI-Chip'] : ['Processor', 'Graphics cards', 'AI chip'];
    for (const wText of expectedWhere) check(novieText.includes(wText), `${at}: helper where translated (${wText})`);
    check(!novieText.includes('mystery-board'), `${at}: unknown helper where never shown`);
    check(await p.locator('[data-home-novie] [data-helper-where]').count() === 4, `${at}: only known helper where tags rendered`);
    await p.locator('[data-home-novie]').scrollIntoViewIfNeeded(); await p.waitForTimeout(120); await shot('4b-novie'); await whole('novie');
    if (lang === 'de-DE') {
      await p.addStyleTag({ content: 'html{font-size:200%!important}' }); await p.waitForTimeout(200);
      for (const g of ['finds', 'sees', 'hears', 'acts', 'checks']) if (await p.locator(`[data-home-group=${g}]`).getAttribute('aria-expanded') !== 'true') await p.locator(`[data-home-group=${g}]`).click();
      await p.waitForTimeout(150);
      const layout = await p.evaluate(() => {
        const home = document.querySelector('[data-models-home]');
        const out = [...home.querySelectorAll('*')].filter((e) => { const r = e.getBoundingClientRect(); return r.width && (r.right > innerWidth + 1 || r.left < -1); }).map((e) => `${e.className || e.tagName}: ${e.textContent.trim().slice(0, 24)}`).slice(0, 5);
        // Check that state sits UNDER the name on narrow/large text (both group rows and role rows).
        const badRows = [...home.querySelectorAll('.mh-row')].filter((row) => {
          const name = row.querySelector('.mh-name'), st = row.querySelector('.mh-state');
          return name && st && st.getBoundingClientRect().top < name.getBoundingClientRect().bottom - 2;
        }).map((r) => r.dataset.homeGroup);
        const badRoles = [...home.querySelectorAll('.mh-role')].filter((role) => {
          const sum = role.querySelector('summary'), tail = role.lastElementChild;
          return sum && tail && tail.getBoundingClientRect().top < sum.getBoundingClientRect().bottom - 2;
        }).map((r) => r.dataset.homeRole);
        // Check that "Bildschirm" in "Findet Knöpfe auf einem Bildschirm" stays unbroken on a single line.
        const screenSum = home.querySelector('[data-home-role="screen"] summary');
        let bildschirmLines = 0;
        if (screenSum && screenSum.firstChild) {
          const txt = screenSum.firstChild.textContent || '';
          const idx = txt.indexOf('Bildschirm');
          if (idx >= 0) {
            const rng = document.createRange();
            rng.setStart(screenSum.firstChild, idx);
            rng.setEnd(screenSum.firstChild, idx + 'Bildschirm'.length);
            bildschirmLines = rng.getClientRects().length;
          }
        }
        return { out, badRows, badRoles, bildschirmLines, side: Math.max(document.documentElement.scrollWidth - innerWidth, home.scrollWidth - home.clientWidth) };
      });
      await p.locator('.mh-hero').scrollIntoViewIfNeeded(); await p.waitForTimeout(120); await shot('5-large-text');
      await p.locator('[data-home-novie]').scrollIntoViewIfNeeded(); await p.waitForTimeout(120); await shot('5c-large-novie');
      await p.locator('[data-home-role=screen]').scrollIntoViewIfNeeded(); await p.waitForTimeout(120); await shot('5b-large-acts');
      check(layout.out.length === 0, `${at}: text twice as large: nothing past the edge ${layout.out.join(' | ')}`);
      check(layout.side <= 1, `${at}: text twice as large: no sideways scroll (${layout.side})`);
      check(layout.badRows.length === 0, `${at}: text twice as large: group state under name (${layout.badRows.join(', ')})`);
      check(layout.badRoles.length === 0, `${at}: text twice as large: role state under name (${layout.badRoles.join(', ')})`);
      check(layout.bildschirmLines === 1, `${at}: text twice as large: "Bildschirm" unbroken (${layout.bildschirmLines} line(s))`);
    }
    // Each on a page of its own: what he came for stands at the top, without scrolling.
    for (const [act, what] of [['add', '[data-hub-search]'], ['free', 'li[data-model]']]) {
      await p.goto('about:blank'); await p.goto(`${base}/ui-v2.html#/${phone ? 'engine' : 'settings/engine'}`); await p.locator(`[data-home-act=${act}]`).click(); await p.locator(`[data-engine-alone=${act}] ${what}`).first().waitFor({ timeout: 15000 }); await p.waitForTimeout(300);
      const top = await p.locator(`[data-engine-alone=${act}] ${what}`).first().evaluate((e) => Math.round(e.getBoundingClientRect().top)), side = await p.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      check(top > 0 && top < tall * 0.62, `${at}: ${act}: in view at once (${top})`); check(side <= 1, `${at}: ${act}: nothing sideways (${side})`); await shot(`6-${act}`);
      await p.locator('[data-engine-home]').click(); await p.locator('[data-models-home]').waitFor({ timeout: 15000 }); check(true, `${at}: ${act}: and back`);
    }
    await ctx.close();
  } finally { server.kill(); }
}
(async () => {
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(VIEWS.map((v) => view(browser, v).catch((e) => check(false, `${v.w}: ${e.message.split('\n').slice(0, 3).join(' ')}`)))); } finally { await browser.close(); }
  console.log(`${passed} passed, ${failed} failed`); process.exit(failed ? 1 : 0);
})();
