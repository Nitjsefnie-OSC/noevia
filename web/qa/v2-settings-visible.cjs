#!/usr/bin/env node
// What Settings > Appearance, Layout and Mods promise is seen on the page. 1. Transparency and True black, measured on Chat, Agents, Code and Settings in all ten themes,
// dark and light: the colours of the bars and the menu, how many pixels differ, and that nothing moves. 2. Every control is pressed and the pages are compared before and
// after. Chromium and WebKit (QA_ENGINES). Synthetic data.
// Three scripts, so that the runner finishes each of them: this one measures (1); v2-settings-controls-phone and v2-settings-controls-computer press the controls (2), with the
// code below. Together they are the whole of it (tests/client/qa-side-by-side.test.cjs).
//   npm run build && QA_SHOTS=<dir> QA_ENGINES="chromium webkit" node qa/v2-settings-visible.cjs        QA_PART="measure controls floats"  QA_SIZE=phone|computer  QA_AT_ONCE=3
'use strict';
const path = require('node:path'); const fs = require('node:fs'); const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const pw = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist')); const PORT = takePort(); const BASE = `http://127.0.0.1:${PORT}`; const SHOTS = process.env.QA_SHOTS || '';
const PARTS = (process.env.QA_PART || 'measure').split(' ');
/** Runs the jobs, a few at a time: each has a browser context of its own. */
const sideBySide = async (jobs, atOnce = Math.max(1, Math.floor(Number(process.env.QA_AT_ONCE)) || 3)) => { const left = [...jobs]; await Promise.all(Array.from({ length: atOnce }, async () => { while (left.length) await left.shift()(); })); };
let failed = 0; const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const THEMES = process.env.QA_THEMES?.split(' ') ?? ['burgundy', 'cobalt', 'terracotta', 'pine', 'slate', 'violet', 'espresso', 'rose', 'graphite', 'matcha'];
const PAGES = [['chat', '#/chat/qa-c1'], ['agents', '#/agents'], ['code', '#/code'], ['settings', '#/settings/appearance']];
const FILL = ['The harbour was quiet when the last boat came in.', 'Seven lanterns hung along the pier, one for each day.', 'Somebody had left a blue scarf on the bench.'];

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: 'ignore' });
  // Drawn the way a device with a graphics chip does it: without one the browser's blur leaves sharp letters at the edge of a bar.
  const chromium = await pw.chromium.launch({ args: ['--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'], ...(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {}) });
  const ruler = await (await chromium.newContext()).newPage(); // compares two pictures
  /** The share of pixels, in percent, that differ by more than a hair, in a band of the picture (fractions of its height). */
  const differs = (a, b, from = 0, to = 1) => ruler.evaluate(async ([x, y, f, t]) => {
    const px = async (s) => { const i = new Image(); i.src = `data:image/png;base64,${s}`; await i.decode(); const c = new OffscreenCanvas(i.width, i.height); const g = c.getContext('2d'); g.drawImage(i, 0, 0); return g.getImageData(0, Math.floor(i.height * f), i.width, Math.max(1, Math.floor(i.height * (t - f)))).data; };
    const [p, q] = [await px(x), await px(y)]; if (p.length !== q.length) return 100; let n = 0; for (let k = 0; k < p.length; k += 4) if (Math.abs(p[k] - q[k]) + Math.abs(p[k + 1] - q[k + 1]) + Math.abs(p[k + 2] - q[k + 2]) > 9) n++; return Math.round(n / (p.length / 4) * 1000) / 10;
  }, [a.toString('base64'), b.toString('base64'), from, to]);
  /** How far apart two pictures are on average, in steps of 255. */
  const apart = (a, b) => ruler.evaluate(async ([x, y]) => { const px = async (d) => { const i = new Image(); i.src = `data:image/png;base64,${d}`; await i.decode(); const c = new OffscreenCanvas(i.width, i.height); const g = c.getContext('2d'); g.drawImage(i, 0, 0); return g.getImageData(0, 0, i.width, i.height).data; }; const [p, q] = [await px(x), await px(y)]; if (p.length !== q.length) return -1; let n = 0; for (let k = 0; k < p.length; k += 4) n += (Math.abs(p[k] - q[k]) + Math.abs(p[k + 1] - q[k + 1]) + Math.abs(p[k + 2] - q[k + 2])) / 3; return Math.round(n / (p.length / 4) * 10) / 10; }, [a.toString('base64'), b.toString('base64')]);
  /** The share of pixels, in percent, that are pure black in a band. */
  const share = (a, f, t, wide = 1) => ruler.evaluate(async ([x, y, z, w]) => { const i = new Image(); i.src = `data:image/png;base64,${x}`; await i.decode(); const c = new OffscreenCanvas(i.width, i.height); const g = c.getContext('2d'); g.drawImage(i, 0, 0); const p = g.getImageData(0, Math.floor(i.height * y), Math.floor(i.width * w), Math.floor(i.height * (z - y))).data; let n = 0; for (let k = 0; k < p.length; k += 4) if (p[k] + p[k + 1] + p[k + 2] === 0) n++; return Math.round(n / (p.length / 4) * 1000) / 10; }, [a.toString('base64'), f, t, wide]);
  const context = async (browser, phone, mode, store = {}) => {
    const ctx = await browser.newContext({ viewport: phone ? { width: 390, height: 844 } : { width: 1280, height: 800 }, colorScheme: mode, reducedMotion: 'reduce', ...(phone ? { ...(browser.browserType().name() === 'firefox' ? {} : { isMobile: true }), hasTouch: true } : {}) });
    await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    await ctx.addInitScript((s) => { if (sessionStorage.getItem('qa-set')) return; sessionStorage.setItem('qa-set', '1'); for (const [k, v] of Object.entries(s)) localStorage.setItem(`noevia.v2.${k}`, JSON.stringify(v)); }, { theme: mode, ...store });
    return ctx;
  };
  /** Opens a page, makes it long enough to scroll, and stands in the middle of it. */
  const stand = async (p, hash, fill = true) => {
    await p.goto(`${BASE}/ui-v2.html${hash}`); await p.locator('main').waitFor({ timeout: 20000 }); await p.waitForTimeout(650);
    await p.evaluate(([lines, on]) => {
      delete document.documentElement.dataset.glass; // a software-drawn browser is slow: that is not what is looked at here
      const all = [...document.querySelectorAll('.run [data-slot="scroll-area-viewport"], .run-scroll')].filter((e) => e.clientHeight > 100); const s = all[0]; if (!s || !on) return;
      if (!document.getElementById('qa-fill')) { const i = document.createElement('div'); i.id = 'qa-fill'; i.style.padding = '0 16px'; i.innerHTML = Array.from({ length: 40 }, (_, k) => `<p style="margin:10px 0">${lines[k % 3]}${window.innerWidth < 768 ? '' : ` ${lines[(k + 1) % 3]} ${lines[(k + 2) % 3]}`}</p>`).join(''); (s.dataset.slot ? s.firstElementChild : s).append(i); }
      s.scrollTop = Math.round((s.scrollHeight - s.clientHeight) / 2);
    }, [FILL, fill]);
    await p.waitForTimeout(200);
  };
  const look = (p) => p.evaluate(() => { const one = (q) => { const e = document.querySelector(q); if (!e) return null; const c = getComputedStyle(e); const r = e.getBoundingClientRect(); return { bg: c.backgroundColor, blur: c.backdropFilter || c.webkitBackdropFilter || 'none', at: [r.left, r.top, r.width, r.height].map(Math.round).join(' ') }; }; return { top: one('.top'), bar: one('.tabbar'), foot: one('.run-foot'), box: one('.composer'), page: getComputedStyle(document.querySelector('.phone-page') ?? document.body).backgroundColor }; });
  const black = (c) => /^(rgb\(0, 0, 0\)|#000000|color\(srgb 0 0 0\)|oklab\(0 0 0\))$/.test(c ?? ''); const clear = (c) => /\/ 0?\.\d+\)$|^rgba\(.*, 0?\.\d+\)$/.test(c ?? '');
  try {
    for (let i = 0; i < 200; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    for (const engine of (process.env.QA_ENGINES || 'chromium').split(' ')) {
      // Another browser may come from a Playwright of its own (QA_OTHER_MODULE), with its own libraries (QA_OTHER_LIBS).
      const browser = engine === 'chromium' ? chromium : await require(process.env.QA_OTHER_MODULE || process.env.PLAYWRIGHT_MODULE || 'playwright')[engine].launch(process.env.QA_OTHER_LIBS ? { env: { ...process.env, LD_LIBRARY_PATH: process.env.QA_OTHER_LIBS } } : {});
      if (PARTS.includes('measure')) await sideBySide((process.env.QA_MODES || 'dark light').split(' ').flatMap((mode) => THEMES.map((theme) => async () => {
        const got = {}; const pic = {};
        for (const [name, look1] of [...(mode === 'dark' ? [['black', { trueBlack: true, glass: 'off' }], ['black-little', { trueBlack: true, glass: 'little' }], ['black-more', { trueBlack: true, glass: 'more' }]] : []), ['off', { trueBlack: false, glass: 'off' }], ['little', { trueBlack: false, glass: 'little' }], ['more', { trueBlack: false, glass: 'more' }]]) {
          const ctx = await context(browser, true, mode, { appearance: { preset: theme, ...look1 } }); const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${engine} ${theme}: page error ${e.message}`));
          for (const [page, hash] of PAGES) { await stand(p, hash); got[`${name} ${page}`] = await look(p); pic[`${name} ${page}`] = await p.screenshot(); }
          await stand(p, '#/settings/appearance', false); await p.evaluate(() => { for (const e of document.querySelectorAll('main .run, main .run *')) e.style.setProperty('visibility', 'hidden', 'important'); }); await p.waitForTimeout(150); pic[`${name} rest`] = await p.screenshot(); // nothing at all under the bars: a line of the page that lay there once counted as a grey bar
          await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`); await p.locator('main [data-menu-button]').first().tap(); await p.waitForTimeout(500);
          got[`${name} menu`] = await p.evaluate(() => getComputedStyle(document.querySelector('.phone-menu')).backgroundColor); pic[`${name} menu`] = await p.screenshot(); await ctx.close();
        }
        const at = `${engine} ${mode} ${theme}`;
        for (const [page] of PAGES) for (const set of mode === 'dark' ? ['', 'black'] : ['']) {
          const names = set ? ['black', 'black-little', 'black-more'] : ['off', 'little', 'more']; const at = `${engine} ${mode} ${theme}${set ? ' on True black' : ''}`;
          const [o, l, m] = names.map((n) => got[`${n} ${page}`]); const parts = ['top', 'bar', ...(page === 'chat' ? ['foot', 'box'] : [])];
          for (const w of parts) check(o[w] && !clear(o[w].bg) && o[w].blur === 'none' && clear(l[w]?.bg) && clear(m[w]?.bg) && l[w].bg !== m[w].bg, `${at} ${page}: ${w} is solid, a little and more see-through (${o[w]?.bg}, ${l[w]?.bg}, ${m[w]?.bg})`);
          check(['top', 'bar', 'foot', 'box'].every((w) => o[w]?.at === l[w]?.at && o[w]?.at === m[w]?.at), `${at} ${page}: nothing moves`);
          // The top bar and the bottom bar are the bands of the picture the choice is about.
          const bands = [[0, 0.055], [0.935, 1]]; const [ol, om, lm] = [[0, 1], [0, 2], [1, 2]].map(([a, b]) => [names[a], names[b]]).map(([a, b]) => Promise.all(bands.map(([f, t]) => differs(pic[`${a} ${page}`], pic[`${b} ${page}`], f, t))));
          const [d1, d2, d3] = [await ol, await om, await lm]; check([d1, d2, d3].every((d) => Math.max(...d) >= 2), `${at} ${page}: the choices differ on the bars (off/little ${d1}%, off/more ${d2}%, little/more ${d3}%)`);
          if (mode === 'dark' && !set) { const b = got[`black ${page}`]; check(black(b.page) && black(b.top.bg) && black(b.bar.bg), `${at} ${page}: True black, page and bars (${b.page}, ${b.top.bg}, ${b.bar.bg})`); const d = await differs(pic[`black ${page}`], pic[`off ${page}`]); check(d > 50, `${at} ${page}: True black off is another picture (${d}%)`); }
        }
        if (mode === 'dark') check(black(got['black menu']) && !black(got['off menu']), `${at}: the menu is black, and the theme's own without (${got['black menu']}, ${got['off menu']})`);
        // With nothing behind, the bars are the same picture as with Off, and that is black: every pixel that is no word, line or icon is #000.
        if (mode === 'dark') for (const k of ['black-little', 'black-more']) { const inMenu = await share(pic[`${k} menu`], 0.86, 1, 0.65); const [now, was] = await Promise.all([k, 'black'].map((n) => share(pic[`${n} rest`], 0.935, 1))); check(inMenu > 90 && now > 85 && Math.abs(now - was) <= 2, `${at}: ${k}, black stays black where nothing is behind (menu ${inMenu}%, bar ${now}%, with Off ${was}%)`); }
        const [a, b] = [await differs(pic['off menu'], pic['little menu']), await differs(pic['off menu'], pic['more menu'])]; check(a >= 2 && b >= a, `${at}: the menu shows the choice (${a}%, ${b}%)`);
        if (SHOTS && ['burgundy', 'cobalt'].includes(theme)) { fs.mkdirSync(SHOTS, { recursive: true }); for (const [k, v] of Object.entries(pic)) fs.writeFileSync(path.join(SHOTS, `${engine}-${mode}-${theme}-${k.replace(' ', '-')}.png`), v); }
      })));
      // What sticks inside a page that runs on beneath the bars keeps clear of them by itself: the box of a new chat above the bottom bar, the Engine's line under the top bar.
      if (PARTS.includes('measure')) {
        const ctx = await context(browser, true, 'dark', { appearance: { preset: 'cobalt', trueBlack: false, glass: 'more' } }); const p = await ctx.newPage(); await p.setViewportSize({ width: 390, height: 470 });
        const edges = (sel, bar) => p.evaluate(([x, y]) => { const e = document.querySelector(x); const b = document.querySelector(y)?.getBoundingClientRect(); if (!e || !b) return null; let s = e.parentElement; while (s && !(s.scrollHeight > s.clientHeight + 4 && /auto|scroll/.test(getComputedStyle(s).overflowY))) s = s.parentElement; const r = e.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, barTop: b.top, barBottom: b.bottom, scrolls: s ? s.scrollHeight - s.clientHeight : 0 }; }, [sel, bar]);
        await p.goto(`${BASE}/ui-v2.html#/chat`); await p.locator('[data-home-docked] textarea').waitFor(); await p.locator('[data-home-docked] textarea').fill(Array.from({ length: 12 }, (_, i) => `Line ${i}`).join('\n')); await p.locator('[data-home-docked] textarea').blur(); await p.waitForTimeout(400);
        await p.evaluate(() => { document.querySelector('[data-home-docked]').scrollTop = 0; }); await p.waitForTimeout(200);
        const box = await edges('[data-home-docked] .home-box', '.tabbar'); check(box && box.bottom <= box.barTop + 1, `${engine} phone, low: the box of a new chat stands above the bottom bar (${JSON.stringify(box)})`);
        await p.goto('about:blank'); await p.goto(`${BASE}/ui-v2.html#/engine`); await p.locator('[data-engine-jump]').first().waitFor({ timeout: 10000 }).catch(() => undefined); await p.waitForTimeout(500);
        await p.evaluate(() => { let s = document.querySelector('[data-engine-jump]')?.parentElement; while (s && !(s.scrollHeight > s.clientHeight + 4 && /auto|scroll/.test(getComputedStyle(s).overflowY))) s = s.parentElement; if (s) s.scrollTop = 400; }); await p.waitForTimeout(200);
        const line = await edges('[data-engine-jump]', '.top'); check(line && line.top >= line.barBottom - 1, `${engine} phone, low: the Engine's line stands under the top bar (${JSON.stringify(line)})`);
        // Less transparency and forced colours win over More.
        if (engine === 'chromium') { const cdp = await ctx.newCDPSession(p); for (const [name, value] of [['prefers-reduced-transparency', 'reduce'], ['forced-colors', 'active']]) {
          await cdp.send('Emulation.setEmulatedMedia', { features: [{ name, value }] }); await p.goto('about:blank'); await p.goto(`${BASE}/ui-v2.html#/chat/qa-c1`); await p.locator('.composer').first().waitFor(); await p.waitForTimeout(400);
          const seen = await p.evaluate(() => ['.top', '.tabbar', '.run-foot', '.composer'].map((q) => { const c = getComputedStyle(document.querySelector(q)); return [q, c.backgroundColor, c.backdropFilter]; })); check(seen.every(([, bg, blur]) => !clear(bg) && blur === 'none'), `chromium ${name}: everything is solid (${JSON.stringify(seen)})`); } }
        await ctx.close();
      }
      // The end of a talk stands above the message box, not under it: chat, Code and the start of a chat, on a phone and on a computer.
      if (PARTS.includes('floats') && process.env.QA_FLOAT_THEMES !== 'cobalt') for (const phone of [true, false]) {
        const ctx = await context(browser, phone, 'dark', { appearance: { preset: 'cobalt', trueBlack: false, glass: 'more' } }); const p = await ctx.newPage();
        for (const [name, hash] of [['chat', '#/chat/qa-c1'], ['agents', '#/agents'], ['code', '#/code']]) {
          await stand(p, hash);
          const e = await p.evaluate(async () => {
            const s = [...document.querySelectorAll('.run [data-slot="scroll-area-viewport"], .run-scroll')].filter((x) => x.clientHeight > 100)[0]; const last = document.getElementById('qa-fill')?.lastElementChild; if (!s || !last) return null;
            s.scrollTop = s.scrollHeight; await new Promise((r) => setTimeout(r, 300)); const covers = [...document.querySelectorAll('.run-foot, .tabbar')].map((x) => x.getBoundingClientRect()).filter((r) => r.height > 0).map((r) => r.top); const b = last.getBoundingClientRect();
            return { end: Math.round(b.bottom), free: Math.round(Math.min(window.innerHeight, ...covers)), top: Math.round(s.getBoundingClientRect().top) };
          });
          check(e === null || (e.end <= e.free + 1 && e.end > e.free - 160), `${engine} ${phone ? 'phone' : 'computer'} ${name}: the end stands above what covers the page (${JSON.stringify(e)})`);
        }
        await ctx.close();
      }
      // On a computer: everything that floats, the side list and the message box, over a chat that has been scrolled.
      if (PARTS.includes('floats')) for (const mode of ['dark', 'light']) for (const theme of (process.env.QA_FLOAT_THEMES || 'burgundy cobalt').split(' ')) for (const trueBlack of mode === 'dark' ? [true, false] : [false]) {
        const at = `${engine} computer ${mode} ${theme}${trueBlack ? ' on True black' : ''}`; const seen = {};
        const FLOATS = [['side list', '.second-menu .side', null], ['message box', '.composer', null], ['Search', '[data-slot="dialog-content"].palette', async (p) => { await p.keyboard.press('Control+k'); }], ['Tools', '.nv-popover', async (p) => { await p.locator('[data-control="tools"]').first().click(); }],
          ['models', '[data-model-picker="desktop"]', async (p) => { await p.locator('[data-control="model"] button').first().click(); }], ['account menu', '.nv-dropdown', async (p) => { await p.locator('[data-profile-button]').first().click(); }], ['menu of a chat', '.nv-dropdown', async (p) => { await p.locator('.side [data-row-menu]').first().click({ force: true }); }], ['Settings', '[data-settings-modal]', async (p) => { await p.evaluate(() => { location.hash = '#/settings/appearance'; }); }]];
        for (const glass of ['off', 'little', 'more']) {
          const ctx = await context(browser, false, mode, { appearance: { preset: theme, trueBlack, glass } }); const p = await ctx.newPage();
          for (const [name, sel, open] of FLOATS) {
            try {
              await p.goto('about:blank'); /* nothing left open from before */ await stand(p, '#/chat/qa-c1'); if (open) await open(p); const el = p.locator(sel).last(); await el.waitFor({ state: 'visible', timeout: 8000 }); await p.waitForTimeout(500); const box = await el.boundingBox();
              seen[`${name} ${glass}`] = { box, pic: await p.screenshot({ clip: box }), whole: SHOTS && open ? await p.screenshot() : null, css: await el.evaluate((e) => { const c = getComputedStyle(e); return { fill: parseFloat(c.getPropertyValue('--see-float')) / 100, floats: e.matches('.nv-float'), bg: c.backgroundColor, blur: c.backdropFilter || c.webkitBackdropFilter || 'none' }; }) };
            } catch (e) { check(false, `${at} ${name} ${glass}: ${e.message.split('\n')[0]}`); }
          }
          if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); for (const [name] of FLOATS) { const s = seen[`${name} ${glass}`]; if (s?.whole) fs.writeFileSync(path.join(SHOTS, `float-${mode}${trueBlack ? '-black' : ''}-${theme}-${name.replace(/ /g, '-')}-${glass}.png`), s.whole); } }
          await ctx.close();
        }
        for (const [name] of FLOATS) {
          const [o, l, m] = ['off', 'little', 'more'].map((g) => seen[`${name} ${g}`]); if (!o || !l || !m) continue; const size = (x) => [x.box.x, x.box.y, x.box.width, x.box.height].map(Math.round).join(' ');
          check(!clear(o.css.bg) && clear(l.css.bg) && clear(m.css.bg) && l.css.bg !== m.css.bg, `${at} ${name}: solid, a little, more (${o.css.bg}, ${l.css.bg}, ${m.css.bg})`); check(size(o) === size(l) && size(o) === size(m), `${at} ${name}: nothing moves (${size(o)}, ${size(l)}, ${size(m)})`);
          const [a, b, c] = [await differs(o.pic, l.pic), await differs(o.pic, m.pic), await differs(l.pic, m.pic)];
          // The fill that was measured to be readable is the one on screen: a stronger rule once gave every window the bars' fill.
          for (const x of [l, m]) if (x.css.floats) check(Math.abs(Number(x.css.bg.match(/([\d.]+)\)$/)?.[1]) - x.css.fill) < 0.01, `${at} ${name}: filled as meant (${x.css.bg}, ${x.css.fill})`);
          // The side list has only the theme's light behind it, and with True black nothing: there it stays black, and the page says so.
          if (trueBlack && name === 'side list') check((await share(m.pic, 0.6, 0.8)) > 80, `${at} ${name}: stays black`); else {
            // On True black, which he uses, the steps have to be plain; a small menu over a side list of nearly its own colour can differ by little, and the numbers say so.
            const [d, e, f] = [await apart(o.pic, l.pic), await apart(o.pic, m.pic), await apart(l.pic, m.pic)];
            // The model menu is nearly black by itself: what differs there is the text behind it.
            check(trueBlack ? b >= 30 && e >= (name === 'models' ? 5 : 8) && f >= (name === 'models' ? 1.5 : 2.5) : b >= 5 && e > d - 0.2 && e >= 1, `FLOAT ${at} ${name}: off/little ${a}% by ${d}, off/more ${b}% by ${e}, little/more ${c}% by ${f} of 255`);
          }
        }
      }
      if (PARTS.includes('controls') && engine === 'chromium') for (const phone of { phone: [true], computer: [false] }[process.env.QA_SIZE] ?? [true, false]) {
        const size = phone ? 'phone' : 'computer'; const VIEWS = [['new chat', '#/chat'], ['chat', '#/chat/qa-c1'], ['agents', '#/agents'], ['settings', '#/settings/about']];
        const views = async (p) => { const out = {}; for (const [n, h] of VIEWS) { await stand(p, h, false); out[n] = await p.screenshot(); if (phone && n !== 'settings' && n !== 'new chat') { await p.locator('main [data-menu-button]').first().tap(); await p.waitForTimeout(400); out[`${n} menu`] = await p.screenshot(); } } return out; };
        const seg = (label) => `[role="radiogroup"][aria-label="${label}"] [role="radio"]`; const PAPER = { id: 'qa-paper', name: 'Paper', version: '1.0.0', enabled: true, theme: { bg: '#faf8f4', surface: '#f0ece3', text: '#1f1d1a', accent: '#8c2d4a' } };
        const appearance = '#/settings/appearance'; const open = (g) => `[data-ap="${g}"]`; const modes = ['dark', 'light'];
        /** [what, page, group to open, what to press, start values, modes it is tried in] */
        const LIST = [
          ...['light', 'system'].map((x) => [`Themes: ${x}`, appearance, 'themes', `[data-theme-choice="${x}"]`, {}, ['dark'], x === 'system' ? 'light' : 'dark']), ['Themes: dark', appearance, 'themes', '[data-theme-choice="dark"]', {}, ['light']],
          ...THEMES.filter((t) => t !== 'burgundy').map((t, i) => [`Themes: ${t}`, appearance, 'themes', `.swatch >> nth=${THEMES.indexOf(t)}`, {}, i ? ['dark'] : modes]), ['Themes: Burgundy', appearance, 'themes', '.swatch >> nth=0', { appearance: { preset: 'pine' } }, modes],
          ['Colors: True black', appearance, 'colors', '[data-testid="settings-true-black"]', {}, ['dark']],
          ...[['Background', '#24303a'], ['Surface', '#345566'], ['Text', '#e0ffd0'], ['Accent', '#33aa55']].map(([n, hex], i) => [`Colors: ${n}`, appearance, 'colors', { fill: `.ap-hex >> nth=${i}`, hex }, {}, ['dark']]),
          ['Colors: Back to the theme', appearance, 'colors', '[data-colors-back]', { appearance: { custom: { bg: '#24303a', surface: '#2f3d49', text: '#f0f0f0', accent: '#33aa55' }, trueBlack: false } }, ['dark']],
          ...['classic', 'onest', 'suse'].map((f) => [`Fonts: ${f}`, appearance, 'fonts', `[data-font-set="${f}"]`, {}, ['dark']]), ['Fonts: soft', appearance, 'fonts', '[data-font-set="soft"]', { appearance: { font: 'classic' } }, ['dark']],
          ...[0, 2].map((i) => [`Shape: ${['Sharp', 'Default', 'Round'][i]}`, appearance, 'shape', `[data-ap="shape"] [role="radio"] >> nth=${i}`, {}, ['dark']]),
          ...['little', 'more'].map((k) => [`Transparency: ${k}`, appearance, 'transparency', `[data-transparency-choice="${k}"]`, {}, modes]), ['Transparency: off', appearance, 'transparency', '[data-transparency-choice="off"]', { appearance: { glass: 'more' } }, modes],
          ...['simple', 'pro'].map((k) => [`Layout: ${k}`, '#/settings/layout', null, `[data-layout-preset="${k}"]`, {}, ['dark']]), ['Layout: standard', '#/settings/layout', null, '[data-layout-preset="standard"]', { layout: { density: 'compact', preset: 'pro', suggestions: 'hide' } }, ['dark']],
          ['Layout: move a section', '#/settings/layout', null, '[data-rail-move$=":down"] >> nth=0', {}, ['dark']], ...[0, 1].map((i) => [`Layout: hide section ${i + 1}`, '#/settings/layout', null, `li[draggable] [role="switch"] >> nth=${i}`, {}, ['dark']]),
          ['Layout: Sessions in the Agents menu', '#/settings/layout', null, '[data-agent-rail-settings] [role="radio"] >> nth=1', {}, ['dark']],
          ['Layout: suggestions', '#/settings/layout', null, `${seg('Home suggestion prompts')} >> nth=1`, {}, ['dark']], ['Layout: density', '#/settings/layout', null, `${seg('Interface density')} >> nth=1`, {}, ['dark']],
          ...[1, 2].map((i) => [`Layout: inspector ${i}`, '#/settings/layout', null, `${seg('Right inspector default')} >> nth=${i}`, i === 1 ? { inspectorOpen: false } : {}, ['dark']]),
          [phone ? 'Layout: Desktop layout' : 'Layout: Phone layout', '#/settings/layout', null, `${seg('Screen layout')} >> nth=${phone ? 2 : 1}`, {}, ['dark']],
          ['Layout: reset', '#/settings/layout', null, '[data-layout-reset]', { layout: { density: 'compact', suggestions: 'hide' } }, ['dark']],
          ['Layout: save, change, apply', '#/settings/layout', null, [{ fill: '[data-layout-save-input]', hex: 'Mine' }, '[data-layout-save-btn]', '[data-layout-preset="standard"]', '[data-layout-apply] >> nth=0', '[data-layout-undo]'], { layout: { density: 'compact', suggestions: 'hide' } }, ['dark']],
          ['Layout: import', '#/settings/layout', null, [{ fill: '[data-layout-import-input]', hex: JSON.stringify({ density: 'compact', suggestions: 'hide' }) }, '[data-layout-import-btn]'], {}, ['dark']],
          ...['oled-ink', 'paper-editorial', 'compact-technical', 'forest-calm'].map((m) => [`Mods: ${m}`, '#/settings/mods', null, [`[data-mods-choice="${m}"]`, '[data-mods-apply]'], {}, ['dark']]),
          ...[['switch off', '[data-mods-toggle]'], ['remove', '[data-mods-remove]']].map(([n, s]) => [`Mods: ${n}`, '#/settings/mods', null, s, { mods: [PAPER] }, ['dark']]), ['Mods: use its colors', '#/settings/mods', null, '[data-mods-colors-on]', { mods: [{ ...PAPER, colorsOff: true }] }, ['dark']],
          ['Mods: import', '#/settings/mods', null, [{ fill: '[data-mods-import-input]', hex: JSON.stringify({ name: 'Paper', version: '1.0.0', theme: PAPER.theme }) }, '[data-mods-import-btn]'], {}, ['dark']],
        ];
        { // one own colour on True black, then True black off: the theme's own dark is back
          const ctx = await context(browser, phone, 'dark', { appearance: { preset: 'cobalt', trueBlack: true } }); const p = await ctx.newPage(); await p.goto(`${BASE}/ui-v2.html${appearance}`); const head = p.locator('[data-ap="colors"] h3 button'); await head.waitFor({ timeout: 15000 }); await head.click();
          const page = () => p.evaluate(() => getComputedStyle(document.body).backgroundColor); await p.locator('.ap-hex').nth(3).fill('#33aa55'); await p.waitForTimeout(300); const on = await page(); await p.locator('[data-testid="settings-true-black"]').click(); await p.waitForTimeout(300); const off = await page();
          check(black(on) && !black(off), `${size}: own accent, then True black off (${on}, ${off})`); await ctx.close();
        }
        const base = {};
        await sideBySide(LIST.flatMap(([what, hash, group, press, store, tried, scheme]) => tried.map((mode) => async () => {
          const start = { theme: mode, ...store }; const key = JSON.stringify([mode, store]);
          base[key] ??= (async () => { const c = await context(browser, phone, mode, start); const p = await c.newPage(); const v = await views(p); await c.close(); return v; })(); const before = await base[key];
          const ctx = await context(browser, phone, scheme ?? mode, start); const p = await ctx.newPage(); const at = `${size} ${mode} ${what}`;
          try {
            await p.goto(`${BASE}/ui-v2.html${hash}`); await p.waitForTimeout(900);
            if (group) { const head = p.locator(`${open(group)} h3 button`); await head.waitFor({ timeout: 15000 }); if ((await head.getAttribute('aria-expanded')) !== 'true') { await head.click(); await p.waitForTimeout(200); } }
            const live = await p.screenshot(); for (const step of [press].flat()) { if (typeof step === 'string') await p.locator(step).first().click({ timeout: 8000 }); else await p.locator(step.fill).first().fill(step.hex); await p.waitForTimeout(150); }
            await p.waitForTimeout(400); const seen = await differs(live, await p.screenshot()); const after = await views(p); const where = [];
            for (const [n, pic] of Object.entries(after)) { const d = await differs(before[n], pic); if (d >= 0.1) where.push(`${n} ${d}%`); }
            check(where.length > 0, `CONTROL ${at}: ${where.join(', ') || 'no page changes'}; on its own page ${seen}%`);
          } catch (e) { check(false, `CONTROL ${at}: ${e.message.split('\n')[0]}`); }
          await ctx.close();
        })));
      }
      if (engine !== 'chromium') await browser.close();
    }
  } catch (e) { check(false, e.message.split('\n')[0]); } finally { await chromium.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : `${path.basename(process.argv[1], '.cjs')}: all checks passed`); process.exit(failed ? 1 : 0);
})();
