#!/usr/bin/env node
// Playwright check + pictures of the logo styles: the drawing and the colours at each place, in light and dark, in both styles, with every kind of theme; the choice; loading; the sign-in page. Synthetic data.
//   npm run build && QA_SHOTS=<dir> node qa/v2-logo-styles.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = Number(process.env.QA_PORT || 31897);
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const ASSETS = path.join(__dirname, '..', 'src', 'v2', 'assets', 'logo');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const shot = async (p, name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}.png`) }); };

/** Every logo in view: its width, style, drawing, and the colours the browser gives its two parts. */
const painted = (p) => p.evaluate(() => {
  const rgb = (value) => { const c = document.createElement('canvas').getContext('2d', { willReadFrequently: true }); c.fillStyle = value; c.fillRect(0, 0, 1, 1); return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3); };
  const page = Object.fromEntries(['bg', 'surface', 'text', 'accent'].map((k) => { const probe = document.createElement('i'); probe.style.color = `var(--${k})`; document.body.append(probe); const v = rgb(getComputedStyle(probe).color); probe.remove(); return [k, v]; }));
  const { theme, preset } = document.documentElement.dataset;
  return { page, theme: `${preset} ${theme}`, logos: [...document.querySelectorAll('.nv-logo')].filter((el) => el.getBoundingClientRect().width > 0).map((el) => {
    const part = (name) => { const probe = document.createElement('i'); probe.style.color = `var(--logo-${name})`; el.append(probe); const v = rgb(getComputedStyle(probe).color); probe.remove(); return v; };
    const { width, height } = el.getBoundingClientRect();
    return { width, height, look: el.dataset.logo, box: el.querySelector('svg')?.getAttribute('viewBox'), body: part('body'), ring: part('ring') };
  }) };
});
const light = (c) => { const [r, g, b] = c.map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const ratio = (a, b) => { const [x, y] = [light(a), light(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
/** The themes whose ring has a tone of its own, because their accent is too much like their text. */
const OWN_RING = { 'espresso dark': [205, 162, 115], 'espresso light': [143, 98, 56], 'rose dark': [240, 141, 186], 'graphite dark': [154, 154, 154], 'graphite light': [116, 116, 116] };
const near = (a, b) => a.every((v, i) => Math.abs(v - b[i]) <= 2);

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const right = async (p, style, mode, where) => {
    const { page, theme, logos } = await painted(p);
    check(logos.length > 0, `${where}: a logo is there (${logos.map((l) => Math.round(l.width)).join(', ')} px)`);
    for (const l of logos) {
      const size = l.width >= 40 ? '48' : l.width >= 28 ? '32' : l.width >= 20 ? '24' : '16';
      const want = /viewBox="([^"]+)"/.exec(fs.readFileSync(path.join(ASSETS, l.look, `${size}.svg`), 'utf8'))[1];
      check(l.width === l.height && l.box === want, `${where}: ${Math.round(l.width)} px has the drawing ${l.look}/${size}`);
      check(near(l.body, page.text), `${where}: the body has the text's colour (${l.body})`);
      const weakest = Math.min(ratio(l.ring, page.bg), ratio(l.ring, page.surface));
      check(weakest >= 2.95 && (OWN_RING[theme] ? near(l.ring, OWN_RING[theme]) : near(l.ring, page.accent) || Math.min(ratio(page.accent, page.bg), ratio(page.accent, page.surface)) < 3.5), `${where}: the ring has the theme's tone and stands out ${weakest.toFixed(1)}:1 (${l.ring} for ${page.accent})`);
    }
    return logos;
  };
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 }, colorScheme: 'dark', deviceScaleFactor: 2 });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `themes: page error ${e.message}`));
      await p.goto(`${BASE}/ui-v2.html#/settings/appearance`);
      const tile = (id) => p.locator(`.swatch:has(i[data-preset="${id}"])`);
      await tile('pine').waitFor({ timeout: 15000 });
      const ring = async () => (await painted(p)).logos[0].ring.join(); const tab = () => p.locator('link[rel="icon"][type="image/svg+xml"]').getAttribute('href');
      const first = await ring(), firstTab = await tab(), seen = new Set([first]);
      const hold = (type) => tile('pine').dispatchEvent(type, { bubbles: true, button: 0, clientX: 20, clientY: 20, pointerType: 'mouse' });
      await hold('pointerdown'); await p.waitForTimeout(420);
      check(await ring() !== first && await tab() !== firstTab, 'themes: holding a theme shows the logo and the tab icon in it'); await right(p, 'planet', 'dark', 'themes held');
      await hold('pointerup'); await p.waitForTimeout(80);
      check(await ring() === first && await tab() === firstTab, 'themes: letting go puts both back');
      for (const id of ['cobalt', 'pine', 'terracotta', 'slate', 'violet', 'espresso', 'rose', 'graphite', 'matcha']) {
        await tile(id).click(); await right(p, 'planet', 'dark', `themes ${id}`); seen.add(await ring());
        await p.locator('[data-logo-choice="planet"]').evaluate((el) => el.scrollIntoView({ block: 'center' })); await p.waitForTimeout(150); await shot(p, `theme-${id}`);
      }
      check(seen.size === 10, `themes: ten themes, ${seen.size} ring colours`);
      for (const [name, custom] of [['own colours', { bg: '#101820', surface: '#182430', text: '#e8f0ff', accent: '#40c0a0' }], ['a weak accent', { bg: '#101820', surface: '#182430', text: '#e8f0ff', accent: '#203040' }], ['a weak accent on light', { bg: '#fffdf5', surface: '#f4f0e4', text: '#202020', accent: '#ffe9a0' }]]) {
        await p.evaluate((c) => localStorage.setItem('noevia.v2.appearance', JSON.stringify({ custom: c, trueBlack: false })), custom); await p.reload(); await p.locator('[data-logo-choice]').first().waitFor({ timeout: 15000 });
        await right(p, 'planet', '', `themes ${name}`); await p.locator('[data-logo-choice="planet"]').evaluate((el) => el.scrollIntoView({ block: 'center' })); await p.waitForTimeout(150); await shot(p, `theme-${name.replaceAll(' ', '-')}`);
      }
      await ctx.close();
    }
    // For the owner: three themes on a phone, dark and light: header, loading, sign-in, and the tab icon as it is written into the page.
    for (const preset of ['cobalt', 'pine', 'espresso']) for (const mode of ['dark', 'light']) {
      const at = `${preset}-${mode}`;
      const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: mode, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
      await ctx.addInitScript(([t, a]) => { localStorage.setItem('noevia.v2.theme', JSON.stringify(t)); localStorage.setItem('noevia.v2.appearance', JSON.stringify(a)); }, [mode, { preset }]);
      const p = await ctx.newPage(); p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      await p.goto(`${BASE}/ui-v2.html#/chat`); await p.locator('main [data-menu-button]').first().tap(); await p.locator('[data-brand-home] .nv-logo').waitFor({ timeout: 8000 }); await p.waitForTimeout(500);
      await right(p, 'planet', mode, `${at} header`); await shot(p, `three-header-${at}`);
      const tab = decodeURIComponent((await p.locator('link[rel="icon"][type="image/svg+xml"]').getAttribute('href')).split(',').slice(1).join(','));
      const { page } = await painted(p); check(/--logo-ring:#\w{6}/.test(tab), `${at}: the tab icon carries its colours (${page.accent})`);
      if (SHOTS) fs.writeFileSync(path.join(SHOTS, `tab-${at}.svg`), tab);
      let go; const held = new Promise((r) => { go = r; });
      await p.route('**/api/auth/session*', async (route) => { await held; await route.continue().catch(() => undefined); });
      await p.goto(`${BASE}/ui-v2.html?wait=1`, { waitUntil: 'commit' }); await p.locator('.nv-mark-pulse').waitFor({ timeout: 10000 }); await p.waitForTimeout(300);
      await right(p, 'planet', mode, `${at} loading`); await shot(p, `three-loading-${at}`); go(); await p.unroute('**/api/auth/session*');
      await ctx.request.post(`${BASE}/api/auth/logout`, { data: {} });
      await p.goto(`${BASE}/ui-v2.html?out=1`); await p.locator('form').first().waitFor({ timeout: 10000 }); await p.waitForTimeout(400);
      await right(p, 'planet', mode, `${at} sign-in`); await shot(p, `three-signin-${at}`);
      await ctx.close();
    }
    for (const [w, h, phone] of [[1440, 900, false], [390, 844, true]]) for (const mode of ['dark', 'light']) for (const style of ['planet', 'phases']) {
      const at = `${w}-${mode}-${style}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: mode, deviceScaleFactor: 2, ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.addInitScript((m) => { localStorage.setItem('noevia.v2.theme', JSON.stringify(m)); }, mode);
      const p = await ctx.newPage();
      const press = (l) => (phone ? l.tap() : l.click());
      const bad = []; p.on('pageerror', (e) => bad.push(e.message)); p.on('response', (r) => { if (/logo|icon|manifest/.test(r.url()) && r.status() >= 400) bad.push(r.url()); });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      await p.goto(`${BASE}/ui-v2.html#/settings/appearance`);
      const choice = p.locator(`[data-logo-choice="${style}"]`);
      await choice.waitFor({ timeout: 15000 });
      await press(choice);
      check(await choice.getAttribute('aria-pressed') === 'true', `${at}: chosen`);
      await choice.evaluate((el) => el.scrollIntoView({ block: 'center' })); await p.waitForTimeout(400);
      await right(p, style, mode, `${at} settings`);
      const fit = await p.evaluate(() => ({ side: document.documentElement.scrollWidth - document.documentElement.clientWidth, low: [...document.querySelectorAll('[data-logo-choice]')].map((b) => b.getBoundingClientRect().height).filter((x) => x < 44) }));
      check(fit.side <= 0 && fit.low.length === 0, `${at}: the choice fits (${JSON.stringify(fit)})`);
      await shot(p, `settings-${at}`);
      for (const [name, hash] of [['chat', '#/chat'], ['agents', '#/agents'], ['diary', '#/diary']]) {
        await p.goto(`${BASE}/ui-v2.html?again=${name}${hash}`); await p.locator('.nv-logo').first().waitFor({ timeout: 15000 }).catch(() => undefined); await p.waitForTimeout(700);
        if (name === 'chat' || await p.locator('.nv-logo').count()) await right(p, style, mode, `${at} ${name}`);
        await shot(p, `${name}-${at}`);
      }
      if (phone) { await press(p.locator('main [data-menu-button]').first()); await p.locator('[data-brand-home] .nv-logo').waitFor({ timeout: 4000 }); await p.waitForTimeout(400); await right(p, style, mode, `${at} menu`);
        const head = await p.evaluate(() => ({ sign: document.querySelector('[data-brand-home] .nv-logo').getBoundingClientRect().width, bar: document.querySelector('.phone-menu-head').getBoundingClientRect().height, tallest: Math.max(...[...document.querySelectorAll('.phone-menu-head .icon-btn')].map((b) => b.getBoundingClientRect().height)) }));
        check(head.sign === 32 && head.tallest === 44 && head.bar <= 64, `${at}: the sign in the header is 32 px and doesn't make the bar higher (${JSON.stringify(head)})`); await shot(p, `menu-${at}`); }
      const links = await p.evaluate(() => [...document.querySelectorAll('link[rel="icon"], link[rel="apple-touch-icon"], link[rel="manifest"]')].map((l) => l.href));
      check(links.length === 4 && links[0].startsWith('data:image/svg+xml') && links.slice(1).every((l) => l.includes(`/logo/${style}/`) && /\?v=/.test(l)), `${at}: tab icon, home-screen icon and manifest are of this style, with the version`);
      const got = await Promise.all(links.slice(1).map(async (l) => (await ctx.request.get(l)).status()));
      check(got.every((s) => s === 200), `${at}: and all are served (${got.join(' ')})`);
      // The loading screen: the session's answer is held back.
      let go; const held = new Promise((r) => { go = r; });
      await p.route('**/api/auth/session*', async (route) => { await held; await route.continue().catch(() => undefined); });
      await p.goto(`${BASE}/ui-v2.html?wait=1`, { waitUntil: 'commit' }); await p.locator('.nv-mark-pulse').waitFor({ timeout: 10000 }); await p.waitForTimeout(400);
      await right(p, style, mode, `${at} loading`); await shot(p, `loading-${at}`); go(); await p.unroute('**/api/auth/session*');
      await ctx.request.post(`${BASE}/api/auth/logout`, { data: {} });
      await p.goto(`${BASE}/ui-v2.html?out=1`); await p.locator('form, button').first().waitFor({ timeout: 10000 }); await p.waitForTimeout(400);
      await right(p, style, mode, `${at} sign-in`); await shot(p, `signin-${at}`);
      check(bad.length === 0, `${at}: no errors ${bad.slice(0, 3).join(' | ')}`);
      await ctx.close();
    }
  } catch (e) { failed++; console.log(`FAIL: ${e && e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} check(s) failed` : 'v2-logo-styles: all checks passed');
  process.exit(failed ? 1 : 0);
})();
