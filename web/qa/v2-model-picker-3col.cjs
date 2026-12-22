#!/usr/bin/env node
// Playwright viewport, rect-overlap, and 7-state RSI screenshot verification for the compact 3-column model picker.
// Default mode: verifies desktop (1280x720, 1440x900), mobile portrait (390x844, 320x568), landscape (568x320),
// and short desktop (800x320) against v2-stub-server.cjs.
// Set QA_RSI=1 with QA_SHOTS=<dir> to also capture all 7 required RSI states (closed, open, searching-qwen,
// rail-provider, no-effort, unavailable-cloud, keyboard-focus) and print computed layout & contrast metrics.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const RSI = process.env.QA_RSI === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });

const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_PER_CHAT_MODEL: '1', QA_AI_PANE: '1' },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1200);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(800); }
}

const RSI_LOCAL_MODELS = [
  { name: 'Synth-Qwen-35B-A3B-Think', sizeGB: 17.6, loaded: true, labels: ['vision'], maxContext: 131072, suggested: true, capabilities: ['vision', 'tools', 'reasoning'] },
  { name: 'Synth-Qwen-4B-Fast', sizeGB: 3.5, loaded: false, labels: [], maxContext: 65536, suggested: false, capabilities: ['tools'] },
  { name: 'Synth-Studio-26B-Vision', sizeGB: 16.8, loaded: false, labels: ['vision'], maxContext: 131072, suggested: false, capabilities: ['vision', 'tools', 'reasoning'] },
  { name: 'Synth-Quick-8B-Lite', sizeGB: 4.9, loaded: false, labels: [], maxContext: 32768, suggested: false, capabilities: ['tools'] },
  { name: 'Synth-Long-Name-Very-Verbose-Model-Identifier-Q4_K_XL', sizeGB: 12.4, loaded: false, labels: [], maxContext: 65536, suggested: false, capabilities: ['tools', 'reasoning'] },
];

const RSI_PROVIDERS = [
  { id: 'default', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true, managed: true },
  { id: 'claude-cli', label: 'Claude', kind: 'claude-cli', enabled: true, chatSource: 'cli:claude-cli' },
  { id: 'codex-cli', label: 'ChatGPT', kind: 'codex-cli', enabled: true, chatSource: 'cli:codex-cli' },
  { id: 'cloud-alpha', label: 'Alpha API', driver: 'cloud', enabled: true, chatSource: 'provider:cloud-alpha', capabilities: { reasoningEffortParam: true, reasoningEffortModels: ['alpha-pro-think'] } },
  { id: 'cloud-beta', label: 'Beta Cloud', driver: 'cloud', enabled: true },
];

const RSI_PROVIDER_STATUS = [
  { id: 'default', status: 'ready', checkedAt: 1, models: [] },
  {
    id: 'cloud-alpha',
    status: 'ready',
    checkedAt: 1,
    chatSource: 'provider:cloud-alpha',
    models: [
      { id: 'alpha-pro-think', kind: 'chat', pickable: true },
      { id: 'alpha-lite-fast', kind: 'chat', pickable: true },
      { id: 'alpha-offline-v2', kind: 'chat', failed: true, failedReason: 'Rate limit reached' },
    ],
  },
  { id: 'cloud-beta', status: 'error', checkedAt: 1, error: 'API key expired', models: [] },
];

const RSI_CLI_PROVIDERS = [
  { cli: 'claude', title: 'Claude', via: 'cli', installed: true, version: '2.1', state: 'signed_in', plan: 'Max', email: null, checkedAt: 1, canSignIn: false, loginId: null },
  { cli: 'codex', title: 'ChatGPT', via: 'cli', installed: true, version: '0.177', state: 'signed_in', plan: 'Plus', email: null, checkedAt: 1, canSignIn: false, loginId: null },
  { cli: 'agy', title: 'Gemini', via: 'cli', installed: true, version: '1.0', state: 'signed_in', plan: 'Ultra', email: null, checkedAt: 1, canSignIn: false, loginId: null },
];

async function installRsiRoutes(p) {
  await p.route('**/api/models/installed', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(RSI_LOCAL_MODELS) }));
  await p.route('**/api/providers', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ providers: RSI_PROVIDERS }) }));
  await p.route('**/api/providers/status', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ providers: RSI_PROVIDER_STATUS }) }));
  await p.route('**/api/cli-providers', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ providers: RSI_CLI_PROVIDERS }) }));
  await p.route('**/api/auto-roles', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ configured: true, roles: { fast: 'Synth-Qwen-4B-Fast', smart: 'Synth-Qwen-35B-A3B-Think' }, machineModels: [] }) }));
}

async function openChat(browser, base, opts, useRsiRoutes = false) {
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  if (opts.colorScheme === 'light') {
    await p.addInitScript(() => {
      try { localStorage.setItem('noevia.v2.theme', JSON.stringify('light')); } catch {}
    });
  }
  if (useRsiRoutes) await installRsiRoutes(p);
  await p.goto(`${base}/#/chat`);
  if (opts.colorScheme === 'light') {
    await p.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  }
  await p.waitForTimeout(500);
  await signIn(p);
  await p.locator('button[aria-label^="Model "]').first().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(300);
  return { ctx, p, errors };
}

const overflow = (p) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
const visibleInputMinFontPx = (p) => p.evaluate(() => {
  const list = [...document.querySelectorAll('input, select, textarea')]
    .filter((e) => !['checkbox', 'radio', 'range', 'hidden', 'file', 'color'].includes(e.type) && e.getClientRects().length > 0)
    .map((e) => parseFloat(getComputedStyle(e).fontSize));
  return list.length ? Math.min(...list) : 16;
});

async function measureDesktopRects(p) {
  return p.evaluate(() => {
    const popEl = document.querySelector('[data-slot="popover-content"]');
    const topBars = [...document.querySelectorAll('.mode-header, header.top, [data-top-nav]')]
      .map((el) => el.getBoundingClientRect())
      .filter((b) => b.height > 0 && b.width > 0 && b.top < 200);
    const navRect = topBars.length
      ? {
          top: Math.round(Math.min(...topBars.map((b) => b.top))),
          bottom: Math.round(Math.max(...topBars.map((b) => b.bottom))),
          left: Math.round(Math.min(...topBars.map((b) => b.left))),
          right: Math.round(Math.max(...topBars.map((b) => b.right))),
          width: Math.round(Math.max(...topBars.map((b) => b.right)) - Math.min(...topBars.map((b) => b.left))),
          height: Math.round(Math.max(...topBars.map((b) => b.bottom)) - Math.min(...topBars.map((b) => b.top))),
        }
      : null;
    const compEl = document.querySelector('textarea[aria-label="Message"]')?.closest('[data-composer], form, .composer') || document.querySelector('textarea[aria-label="Message"]');
    const r = (el) => { if (!el) return null; const b = el.getBoundingClientRect(); return { top: Math.round(b.top), bottom: Math.round(b.bottom), left: Math.round(b.left), right: Math.round(b.right), width: Math.round(b.width), height: Math.round(b.height) }; };
    const rows = [...(popEl?.querySelectorAll('[role="menuitemradio"]') ?? [])].map((el) => Math.round(el.getBoundingClientRect().height));
    const rail = popEl?.querySelector('[data-provider-rail]');
    return { pop: r(popEl), nav: navRect, composer: r(compEl), rail: r(rail), rowHeights: rows };
  });
}

async function runDesktop(browser, base, viewport, scheme) {
  const tag = `desktop-${viewport.width}x${viewport.height}-${scheme}`;
  const { ctx, p, errors } = await openChat(browser, base, { viewport, colorScheme: scheme }, false);
  const chip = p.locator('button[aria-label^="Model "]').first();
  await chip.click();
  const pop = p.locator('[data-slot="popover-content"]').first();
  await pop.waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(350);
  if (!RSI) await shot(p, `after-${tag}`);

  const rects = await measureDesktopRects(p);
  check(!!rects.pop && rects.pop.height <= viewport.height && rects.pop.height <= 420, `${tag}: popover height ${rects.pop?.height}px <= 420px and <= viewport ${viewport.height}px`);
  check(!!rects.pop && rects.pop.width <= 540 && rects.pop.width >= 340, `${tag}: popover width ${rects.pop?.width}px compact`);
  check(!rects.nav || !rects.pop || rects.pop.top >= rects.nav.bottom - 1, `${tag}: no overlap with top nav (pop.top=${rects.pop?.top}, nav.bottom=${rects.nav?.bottom})`);
  const noCompOverlap = !rects.composer || !rects.pop || rects.pop.bottom <= rects.composer.top + 1 || rects.pop.top >= rects.composer.bottom - 1;
  check(noCompOverlap, `${tag}: zero overlap with composer (pop=${rects.pop?.top}..${rects.pop?.bottom}, composer=${rects.composer?.top}..${rects.composer?.bottom})`);
  check((await overflow(p)) <= 0, `${tag}: no sideways scroll`);
  check((await p.locator('[data-provider-rail]').count()) === 1, `${tag}: left icon rail present`);
  check((await p.locator('[data-slot="popover-content"] input[type="search"]').count()) === 1, `${tag}: search field present`);
  check((await p.locator('[data-effort-column]').count()) === 1, `${tag}: contextual effort column present`);
  const addVisible = await p.evaluate(() => {
    const pop = document.querySelector('[data-slot="popover-content"]');
    const add = pop?.querySelector('[data-picker-add-service]');
    if (!pop || !add) return false;
    const pb = pop.getBoundingClientRect();
    const ab = add.getBoundingClientRect();
    return ab.height >= 28 && ab.top >= pb.top && ab.bottom <= pb.bottom + 1;
  });
  check(addVisible, `${tag}: Add a model service is always visible inside popover bounds`);
  const contrast = await p.evaluate(() => {
    const toRgb = (cssColor) => {
      const c = document.createElement('canvas');
      c.width = 1; c.height = 1;
      const ctx = c.getContext('2d');
      if (!ctx) return null;
      ctx.fillStyle = cssColor;
      ctx.fillRect(0, 0, 1, 1);
      const d = ctx.getImageData(0, 0, 1, 1).data;
      return [d[0], d[1], d[2]];
    };
    const lum = ([r, g, b]) => { const c = [r, g, b].map((v) => { const s = v / 255; return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; }); return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]; };
    const pop = document.querySelector('[data-slot="popover-content"]');
    const row = pop?.querySelector('[role="menuitemradio"] span span');
    if (!pop || !row) return null;
    const bg = toRgb(getComputedStyle(pop).backgroundColor);
    const fg = toRgb(getComputedStyle(row).color);
    if (!bg || !fg) return null;
    const l1 = Math.max(lum(bg), lum(fg));
    const l2 = Math.min(lum(bg), lum(fg));
    return Number(((l1 + 0.05) / (l2 + 0.05)).toFixed(2));
  });
  check(contrast !== null && contrast >= 4.5, `${tag}: WCAG AA contrast on row text vs popover (${contrast}:1 >= 4.5:1)`);
  const everyChatOk = await p.evaluate(() => {
    const ec = document.querySelector('[data-slot="popover-content"] [data-every-chat-tag]');
    const eb = ec?.getBoundingClientRect();
    return !!eb && eb.width > 20 && eb.height > 8;
  });
  check(everyChatOk, `${tag}: free-chat Every chat tag is visible`);
  await p.locator('[data-slot="popover-content"] [data-rail-item="favorites"]').hover();
  await p.waitForTimeout(260);
  const favTip = await p.locator('[data-rail-tooltip]').first().innerText().catch(() => '');
  check(/fav/i.test(favTip), `${tag}: hovering rail Favorites shows visible tooltip ("${favTip}")`);
  check(errors.length === 0, `${tag}: no pageerrors (${errors.join('; ')})`);
  await ctx.close();
}

async function runMobile(browser, base, name, viewport, scheme) {
  const { ctx, p, errors } = await openChat(browser, base, { viewport, isMobile: true, hasTouch: true, colorScheme: scheme }, false);
  const chip = p.locator('button[aria-label^="Model "]').first();
  await chip.tap();
  const sheet = p.locator('[data-slot="drawer-content"], [role="dialog"]').first();
  await sheet.waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(350);
  if (!RSI) await shot(p, `after-${name}-${scheme}`);

  const box = await sheet.boundingBox();
  check(!!box && box.height <= viewport.height, `${name} ${scheme}: sheet height ${box && Math.round(box.height)}px <= viewport ${viewport.height}px`);
  check((await overflow(p)) <= 0, `${name} ${scheme}: no sideways scroll`);
  const minPx = await visibleInputMinFontPx(p);
  check(minPx >= 16, `${name} ${scheme}: all visible inputs >= 16px (min=${minPx}px)`);
  const interactiveCheck = await p.evaluate(() => {
    const drawer = document.querySelector('[data-slot="drawer-content"]');
    if (!drawer) return { count: 0, offenders: ['missing drawer'], stars: [] };
    const els = [...drawer.querySelectorAll('button, input, select, a[href], [role="menuitemradio"], [role="menuitem"]')]
      .filter((e) => e.getClientRects().length > 0 && getComputedStyle(e).visibility !== 'hidden' && getComputedStyle(e).display !== 'none');
    const offenders = [];
    for (const e of els) {
      const b = e.getBoundingClientRect();
      const h = Math.round(b.height);
      const w = Math.round(b.width);
      const isIconOnly = e.hasAttribute('data-rail-add') || e.hasAttribute('data-star-toggle');
      if (h < 44 || (isIconOnly && w < 44)) {
        offenders.push(`${e.tagName.toLowerCase()}[${e.getAttribute('aria-label') || e.getAttribute('data-rail-item') || e.getAttribute('data-star-toggle') || e.type || ''}] ${w}x${h}`);
      }
    }
    const stars = [...drawer.querySelectorAll('[data-star-toggle]')].map((e) => {
      const b = e.getBoundingClientRect();
      return { w: Math.round(b.width), h: Math.round(b.height), opacity: parseFloat(getComputedStyle(e).opacity) };
    });
    return { count: els.length, offenders, stars };
  });
  check(interactiveCheck.count > 0 && interactiveCheck.offenders.length === 0, `${name} ${scheme}: every interactive control inside drawer >= 44px (${interactiveCheck.count} checked, offenders: ${interactiveCheck.offenders.join(', ') || 'none'})`);
  check(interactiveCheck.stars.length > 0 && interactiveCheck.stars.every((s) => s.w >= 44 && s.h >= 44 && s.opacity >= 0.9), `${name} ${scheme}: mobile star toggles visible & >= 44x44 (${JSON.stringify(interactiveCheck.stars[0])})`);
  const visibleRows = await p.evaluate(() => {
    const s = document.querySelector('[data-slot="drawer-content"]');
    if (!s) return 0;
    const sb = s.getBoundingClientRect();
    return [...s.querySelectorAll('[role="menuitemradio"]')].filter((r) => {
      const rb = r.getBoundingClientRect();
      return rb.height > 0 && rb.top < sb.bottom && rb.bottom > sb.top;
    }).length;
  });
  check(visibleRows >= 2, `${name} ${scheme}: at least 2 model rows immediately visible inside sheet (visible=${visibleRows})`);
  check((await p.locator('[data-provider-rail]').count()) === 1, `${name} ${scheme}: provider chips present`);
  check(errors.length === 0, `${name} ${scheme}: no pageerrors (${errors.join('; ')})`);
  await ctx.close();
}

async function runMobileProjectScope(browser, base) {
  for (const [label, opts] of [
    ['mobile-project-fine-390x844', { viewport: { width: 390, height: 844 }, isMobile: false, hasTouch: false, colorScheme: 'dark' }],
    ['mobile-project-touch-390x844', { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }],
  ]) {
    const { ctx, p, errors } = await openChat(browser, base, opts, true);
    await p.goto(`${base}/#/chat/qa-p1`);
    await p.waitForTimeout(600);
    const chip = p.locator('button[aria-label^="Model "]').first();
    await chip.click();
    const sheet = p.locator('[data-slot="drawer-content"], [role="dialog"]').first();
    await sheet.waitFor({ state: 'visible', timeout: 10000 });
    await p.waitForTimeout(350);
    if (label === 'mobile-project-touch-390x844') {
      await shot(p, '390x844-project-scope-dark');
    }
    const mobileLayout = await p.evaluate(() => {
      const sheetEl = document.querySelector('[data-slot="drawer-content"]');
      const rail = sheetEl?.querySelector('[data-provider-rail]')?.getBoundingClientRect();
      const center = sheetEl?.querySelector('[data-model-picker-center]')?.getBoundingClientRect();
      const search = sheetEl?.querySelector('.model-picker-mobile-search')?.getBoundingClientRect();
      const opts = sheetEl?.querySelector('[data-mobile-options]')?.getBoundingClientRect();
      const scopeBtn = sheetEl?.querySelector('[data-mobile-scope-trigger]');
      const scopeRect = scopeBtn?.getBoundingClientRect();
      const effBtn = sheetEl?.querySelector('[data-mobile-effort-trigger]');
      const effRect = effBtn?.getBoundingClientRect();
      return {
        railLeftOfCenter: !!rail && !!center && rail.right <= center.left + 2 && rail.height > 120,
        searchAtBottom: !!search && !!center && search.top >= center.bottom - 2,
        optsAboveSearch: !!opts && !!search && opts.bottom <= search.top + 2,
        scopeH: scopeRect ? Math.round(scopeRect.height) : 0,
        scopeText: scopeBtn?.textContent?.trim() || '',
        effH: effRect ? Math.round(effRect.height) : 0,
      };
    });
    check(mobileLayout.railLeftOfCenter, `${label}: vertical left icon rail sits beside content (${JSON.stringify(mobileLayout)})`);
    check(mobileLayout.searchAtBottom, `${label}: bottom search pill sits below rail & list (${JSON.stringify(mobileLayout)})`);
    check(mobileLayout.optsAboveSearch, `${label}: Options card docked above bottom search pill (${JSON.stringify(mobileLayout)})`);
    check(mobileLayout.scopeH >= 44, `${label}: mobile Scope row >= 44px (${mobileLayout.scopeH}px)`);
    await p.locator('[data-mobile-scope-trigger]').click();
    await p.waitForTimeout(150);
    const toggledText = await p.locator('[data-mobile-scope-trigger]').innerText();
    check(toggledText !== mobileLayout.scopeText, `${label}: tapping Scope row toggles chat <-> project default (${mobileLayout.scopeText} -> ${toggledText})`);
    check(errors.length === 0, `${label}: no pageerrors (${errors.join('; ')})`);
    await ctx.close();
  }
}

async function runTabletTouch(browser, base) {
  const tag = 'tablet-820x1180-touch-dark';
  const { ctx, p, errors } = await openChat(browser, base, { viewport: { width: 820, height: 1180 }, hasTouch: true, isMobile: true, colorScheme: 'dark' }, true);
  await p.locator('button[aria-label^="Model "]').first().tap();
  const pop = p.locator('[data-slot="popover-content"]').first();
  await pop.waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(350);
  await shot(p, RSI ? '820x1180-tablet-touch-dark' : 'after-tablet-820x1180-dark');

  const rects = await measureDesktopRects(p);
  check(!!rects.pop && rects.pop.height <= 420 && rects.pop.height <= 1180, `${tag}: popover height ${rects.pop?.height}px bounded`);
  check(!rects.nav || !rects.pop || rects.pop.top >= rects.nav.bottom - 1, `${tag}: clears top chrome (pop.top=${rects.pop?.top}, nav.bottom=${rects.nav?.bottom})`);
  const noComp = !rects.composer || !rects.pop || rects.pop.bottom <= rects.composer.top + 1 || rects.pop.top >= rects.composer.bottom - 1;
  check(noComp, `${tag}: clears composer (pop=${rects.pop?.top}..${rects.pop?.bottom}, composer=${rects.composer?.top}..${rects.composer?.bottom})`);
  check((await overflow(p)) <= 0, `${tag}: no sideways scroll`);

  // Type a query so the search clear (x) button is visible and measured by the 44px touch check (MED #8)
  const tabletSearch = p.locator('[data-slot="popover-content"] input[type="search"]');
  await tabletSearch.fill('qwen');
  await p.waitForTimeout(150);

  const touchCheck = await p.evaluate(() => {
    const popEl = document.querySelector('[data-slot="popover-content"]');
    if (!popEl) return { count: 0, offenders: ['missing popover'], stars: [], clearCount: 0 };
    const els = [...popEl.querySelectorAll('button, input, select, [role="menuitemradio"], [role="menuitemcheckbox"], [role="menuitem"], [role="option"]')]
      .filter((e) => e.getClientRects().length > 0 && getComputedStyle(e).visibility !== 'hidden' && getComputedStyle(e).display !== 'none');
    const offenders = [];
    for (const e of els) {
      const b = e.getBoundingClientRect();
      const h = Math.round(b.height);
      const w = Math.round(b.width);
      const isIcon = e.hasAttribute('data-rail-item') || e.hasAttribute('data-rail-add') || e.hasAttribute('data-star-toggle') || e.classList.contains('model-picker-search-clear');
      if (h < 44 || (isIcon && w < 44)) {
        offenders.push(`${e.tagName.toLowerCase()}[${e.getAttribute('aria-label') || e.getAttribute('data-rail-item') || e.getAttribute('data-star-toggle') || e.type || ''}] ${w}x${h}`);
      }
    }
    const stars = [...popEl.querySelectorAll('[data-star-toggle]')].map((e) => {
      const b = e.getBoundingClientRect();
      return { w: Math.round(b.width), h: Math.round(b.height), opacity: parseFloat(getComputedStyle(e).opacity) };
    });
    const clearCount = popEl.querySelectorAll('.model-picker-search-clear').length;
    return { count: els.length, offenders, stars, clearCount };
  });
  check(touchCheck.clearCount === 1, `${tag}: search clear button rendered during touch check (count=${touchCheck.clearCount})`);
  check(touchCheck.count > 0 && touchCheck.offenders.length === 0, `${tag}: every interactive control >= 44px on coarse-pointer tablet (${touchCheck.count} checked, offenders: ${touchCheck.offenders.join(', ') || 'none'})`);
  await p.locator('[data-slot="popover-content"] .model-picker-search-clear').tap();
  await p.waitForTimeout(120);
  check(touchCheck.stars.length > 0 && touchCheck.stars.every((s) => s.w >= 44 && s.h >= 44 && s.opacity >= 0.9), `${tag}: stars always visible & >= 44x44 (${JSON.stringify(touchCheck.stars[0])})`);
  const headerAlign = await p.evaluate(() => {
    const s = document.querySelector('[data-slot="popover-content"] .model-picker-search')?.getBoundingClientRect();
    const e = document.querySelector('[data-slot="popover-content"] .model-picker-effort-head')?.getBoundingClientRect();
    if (!s || !e) return null;
    return { searchH: Math.round(s.height), effortH: Math.round(e.height), delta: Math.abs(Math.round(s.height) - Math.round(e.height)) };
  });
  check(!!headerAlign && headerAlign.searchH >= 44 && headerAlign.effortH >= 44 && headerAlign.delta <= 1, `${tag}: effort head matches 44px search head (${JSON.stringify(headerAlign)})`);
  await p.locator('[data-slot="popover-content"] [data-rail-item="favorites"]').tap();
  await p.waitForTimeout(150);
  const showAllH = await p.evaluate(() => {
    const b = document.querySelector('[data-slot="popover-content"] .model-picker-show-all');
    return b ? Math.round(b.getBoundingClientRect().height) : 0;
  });
  check(showAllH >= 44, `${tag}: Show all button >= 44px on coarse-pointer tablet (${showAllH}px)`);
  check(errors.length === 0, `${tag}: no pageerrors (${errors.join('; ')})`);
  await ctx.close();
}

async function runUnsignedSignIn5Sizes(browser, base) {
  const sizes = [
    ['1440x900-dark', { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' }, false],
    ['1440x900-light', { viewport: { width: 1440, height: 900 }, colorScheme: 'light' }, false],
    ['1280x720-dark', { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' }, false],
    ['820x1180-tablet-dark', { viewport: { width: 820, height: 1180 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }, true],
    ['390x844-mobile-dark', { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }, true],
    ['568x320-landscape-dark', { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }, true],
  ];
  for (const [tag, opts, touch] of sizes) {
    const { ctx, p, errors } = await openChat(browser, base, opts, false);
    await p.route('**/api/providers', (route) => route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ providers: [{ id: 'default', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true, managed: true }] }),
    }));
    await p.route('**/api/providers/status', (route) => route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ providers: [{ id: 'default', status: 'ready', checkedAt: 1, models: [] }] }),
    }));
    await p.route('**/api/cli-providers', (route) => route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ providers: [] }),
    }));
    const chip = p.locator('button[aria-label^="Model "]').first();
    await chip.click();
    const row = p.locator('[data-subscription-signin]').first();
    await row.waitFor({ state: 'visible', timeout: 10000 });
    await p.waitForTimeout(250);
    await shot(p, `signin-${tag}`);
    const box = await row.boundingBox();
    const minH = touch ? 44 : 32;
    check(!!box && box.height >= minH, `signin-${tag}: sign-in row height ${box && Math.round(box.height)}px >= ${minH}px`);
    check((await overflow(p)) <= 0, `signin-${tag}: no sideways scroll`);
    if (tag === '1440x900-dark') {
      const search = p.locator('input[type="search"]').first();
      await search.fill('claude');
      await p.waitForTimeout(200);
      await shot(p, 'signin-1440x900-search-claude');
      check((await p.locator('[data-subscription-signin]').count()) === 1, 'signin-1440x900: searching claude matches sign-in row');
      check((await p.getByText('No models match').count()) === 0, 'signin-1440x900: searching claude never shows No models match');
      await row.click();
      await p.waitForTimeout(350);
      const hash = await p.evaluate(() => window.location.hash);
      check(/#\/settings\/(providers|accounts-ai)/.test(hash), `signin-1440x900: clicking sign-in row lands on Settings Providers (${hash})`);
    }
    if (tag.includes('mobile') || tag.includes('landscape')) {
      // A visible way out, big enough for a thumb and never over another control; and an Add that is read in full.
      const m = await p.evaluate(() => {
        const sheet = document.querySelector('[data-model-picker="mobile"]'); const x = sheet.querySelector('[data-picker-close]').getBoundingClientRect(); const add = sheet.querySelector('[data-rail-add]'); const word = add.querySelector('span');
        const mid = x.left + x.width / 2; const hit = [x.top + 2, x.top + x.height / 2, x.bottom - 2].every((y) => !!document.elementFromPoint(mid, y)?.closest('[data-picker-close]')); const first = sheet.querySelector('[role="menuitemradio"], [data-subscription-signin]').getBoundingClientRect();
        return { w: Math.round(x.width), h: Math.round(x.height), hit, overRow: Math.round(x.bottom - first.top), add: word.textContent, addCut: word.scrollWidth > word.clientWidth, addH: Math.round(add.getBoundingClientRect().height), addIn: add.getBoundingClientRect().bottom <= innerHeight };
      });
      check(m.w >= 44 && m.h >= 44 && m.hit && m.overRow <= 0, `signin-${tag}: Close is there, 44 px, clear of the list (${JSON.stringify(m)})`);
      check(m.add === 'Add' && !m.addCut && m.addH >= 44 && m.addIn, `signin-${tag}: "Add" is readable and in view`);
      await p.getByRole('button', { name: 'Close', exact: true }).tap();
      await p.locator('[data-model-picker="mobile"]').waitFor({ state: 'detached', timeout: 5000 });
      check(true, `signin-${tag}: Close shuts the sheet`);
    }
    check(errors.length === 0, `signin-${tag}: no pageerrors (${errors.join('; ')})`);
    await ctx.close();
  }
}

async function runComputerUseWalkthrough(browser, base) {
  // Computer-use UX walkthrough (no CSS/data-attr cheats — user-visible role/name clicks only):
  // Goal 1: "Use your Claude subscription to send a message" in <= 2 clicks from composer!
  const sentBodies = [];
  const { ctx, p, errors } = await openChat(browser, base, { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' }, true);
  await p.route('**/api/chat', async (route) => {
    try { sentBodies.push(route.request().postDataJSON()); } catch {}
    await route.fulfill({
      status: 200,
      contentType: 'text/event-stream',
      body: 'data: {"type":"meta","model":"claude-cli"}\n\ndata: {"type":"delta","text":"Hello from Claude subscription!"}\n\ndata: {"type":"done","model":"claude-cli"}\n\n',
    });
  });

  let clicksFromComposer = 0;
  // Click 1: open the model button in the composer
  await p.getByRole('button', { name: /^Model /i }).first().click();
  clicksFromComposer += 1;
  await p.getByRole('menu').first().waitFor({ state: 'visible', timeout: 10000 });
  // Click 2: click Claude directly (visible without rail hunting or scrolling!)
  await p.getByRole('menuitemradio', { name: /Claude/i }).first().click();
  clicksFromComposer += 1;
  await p.waitForTimeout(250);
  check(clicksFromComposer <= 2, `CU walkthrough plain chat: picked Claude subscription in ${clicksFromComposer} clicks (<= 2)`);
  const chipLabel = await p.getByRole('button', { name: /^Model /i }).first().getAttribute('aria-label');
  check(/Claude/i.test(chipLabel || ''), `CU walkthrough plain chat: composer button now reads Claude (${chipLabel})`);
  await p.getByRole('textbox', { name: /Message/i }).fill('Say hi from Claude');
  await p.getByRole('button', { name: /^Send$/i }).click();
  await p.waitForTimeout(500);
  check(sentBodies.length >= 1 && sentBodies[0]?.source === 'cli:claude-cli' && sentBodies[0]?.model === 'claude-cli' && !('routing' in (sentBodies[0] || {})),
    `CU walkthrough plain chat: POST /api/chat sent #4074 {source:'cli:claude-cli', model:'claude-cli'} without routing (${JSON.stringify(sentBodies[0])})`);
  if (RSI) await shot(p, '1280x720-cu-claude-selected');

  // Goal 2: Navigate organically via sidebar to project "QA HomeLab" (no deep links!),
  // start a project chat, and verify flat picker + "This chat" / "Set as project default" scope toggle!
  const projSaves = [];
  await p.route('**/api/projects/*/config', async (route) => {
    try { projSaves.push(route.request().postDataJSON()); } catch {}
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ ok: true }) });
  });
  await p.getByText('QA HomeLab').first().click();
  await p.waitForTimeout(500);
  // Start a message in the project so we enter a real project chat (zero deep links!)
  await p.getByRole('textbox', { name: /Message/i }).fill('Project kickoff');
  await p.getByRole('button', { name: /^Send$/i }).click();
  await p.waitForTimeout(700);
  await p.getByRole('button', { name: /^Model /i }).first().click();
  await p.getByRole('radio', { name: /Set as project default/i }).waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(250);
  const noOldDropdown = (await p.locator('select[aria-label="Where the model runs"]').count()) === 0;
  const noStackedSections = (await p.locator('[data-slot="popover-content"] section').count()) === 0;
  check(noOldDropdown && noStackedSections, 'CU walkthrough project chat: flat picker has no Where-the-model-runs select and no stacked sections');
  if (RSI) await shot(p, '1280x720-project-chat-scope');
  const effortHeadLines = await p.evaluate(() => {
    const el = document.querySelector('[data-slot="popover-content"] .model-picker-effort-head span');
    return el ? Math.round(el.getBoundingClientRect().height) : 0;
  });
  check(effortHeadLines > 0 && effortHeadLines <= 22, `CU walkthrough project chat: Thinking level label stays single-line (${effortHeadLines}px <= 22px)`);
  await p.getByRole('radio', { name: /Set as project default/i }).click();
  await p.waitForTimeout(150);
  await p.getByRole('option', { name: /Claude.*Each message starts fresh/i }).first().click();
  await p.waitForTimeout(300);
  check(projSaves.some((s) => s?.provider === 'claude-cli' && s?.model === 'claude-cli'), `CU walkthrough project chat: Set as project default saved Claude (${JSON.stringify(projSaves)})`);
  check(errors.length === 0, `CU walkthrough: no pageerrors (${errors.join('; ')})`);
  await ctx.close();
}

async function runShortPopover(browser, base) {
  const { ctx, p, errors } = await openChat(browser, base, { viewport: { width: 800, height: 320 }, colorScheme: 'dark' }, false);
  await p.locator('button[aria-label^="Model "]').first().click();
  const pop = p.locator('[data-slot="popover-content"]').first();
  await pop.waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(300);
  const box = await pop.boundingBox();
  check(!!box && box.height <= 320, `short desktop 800x320: popover height ${box && Math.round(box.height)}px <= viewport 320px`);
  check((await overflow(p)) <= 0, `short desktop 800x320: no sideways scroll`);
  check(errors.length === 0, `short desktop 800x320: no pageerrors (${errors.join('; ')})`);
  await ctx.close();
}

async function runRsiMatrix(browser, base) {
  // 1. Desktop 1280x720 dark: all 7 states!
  const { ctx, p } = await openChat(browser, base, { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' }, true);
  await shot(p, '1280x720-01-closed');

  const chip = p.locator('button[aria-label^="Model "]').first();
  await chip.click();
  await p.locator('[data-slot="popover-content"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(300);
  const m1280 = await measureDesktopRects(p);
  console.log('RSI_METRICS_1280x720:', JSON.stringify(m1280));
  await shot(p, '1280x720-02-open');

  // Searching "qwen"
  const search = p.locator('[data-slot="popover-content"] input[type="search"]');
  await search.fill('qwen');
  await p.waitForTimeout(200);
  await shot(p, '1280x720-03-searching-qwen');
  await search.fill('');
  await p.waitForTimeout(150);

  // Verify visible CLI fresh-turn note (MED #6) and hover rail monogram tooltip (MED #10)
  const cliNoteVisible = await p.evaluate(() => {
    const cn = document.querySelector('[data-slot="popover-content"] [data-cli-note]');
    const cb = cn?.getBoundingClientRect();
    return !!cb && cb.width > 40 && cb.height > 8 && !cn.className.includes('sr-only');
  });
  check(cliNoteVisible, 'RSI 1280x720: CLI fresh-turn note is visibly rendered (not sr-only)');
  await p.locator('[data-rail-item="cloud-alpha"]').hover();
  await p.waitForTimeout(260);
  const tipInfo = await p.evaluate(() => {
    const tip = document.querySelector('[data-rail-tooltip]');
    const center = document.querySelector('[data-model-picker-center]');
    if (!tip || !center) return null;
    const tb = tip.getBoundingClientRect();
    const cb = center.getBoundingClientRect();
    return {
      text: tip.textContent?.trim() || '',
      pointerEvents: getComputedStyle(tip).pointerEvents,
      clearsList: tb.right <= cb.left + 1 || tb.left >= cb.right - 1,
    };
  });
  check(!!tipInfo && tipInfo.text.includes('Alpha API') && tipInfo.pointerEvents === 'none' && tipInfo.clearsList, `RSI 1280x720: rail tooltip shows full name, pointer-events:none, and clears model list (${JSON.stringify(tipInfo)})`);
  await shot(p, '1280x720-04a-rail-tooltip');

  // Provider selected in rail (Alpha API)
  await p.locator('[data-rail-item="cloud-alpha"]').click();
  await p.waitForTimeout(200);
  await shot(p, '1280x720-04-rail-provider');

  // Unavailable cloud model (Beta Cloud down + Alpha failed)
  await p.locator('[data-rail-item="cloud-beta"]').click();
  await p.waitForTimeout(200);
  await shot(p, '1280x720-05-unavailable-cloud');

  // Reset rail to all and keyboard focus moving through list
  await p.locator('[data-rail-item="cloud-beta"]').click();
  await p.waitForTimeout(150);
  await search.focus();
  await p.keyboard.press('ArrowDown');
  await p.keyboard.press('ArrowDown');
  await p.keyboard.press('ArrowDown');
  await p.waitForTimeout(150);
  await shot(p, '1280x720-06-keyboard-focus');

  // Select a model without effort (Synth-Qwen-4B-Fast) and reopen to show effort column hidden!
  await p.locator('[role="menuitemradio"]:not([data-model-role])').filter({ hasText: 'Synth-Qwen-4B-Fast' }).first().click();
  await p.locator('[data-slot="popover-content"]').waitFor({ state: 'hidden', timeout: 5000 }).catch(() => {});
  await p.waitForTimeout(200);
  await chip.click();
  await p.locator('[data-slot="popover-content"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(250);
  const noEffortCount = await p.locator('[data-effort-column]').count();
  check(noEffortCount === 0, `RSI 1280x720: model without effort hides effort column (count=${noEffortCount})`);
  await shot(p, '1280x720-07-no-effort');
  await ctx.close();

  // 1b. Desktop 1280x720 dark on active chat (composer at bottom -> popover anchored above composer!)
  {
    const r = await openChat(browser, base, { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' }, true);
    await r.p.goto(`${base}/#/chat/qa-c1`);
    await r.p.waitForTimeout(600);
    await r.p.locator('button[aria-label^="Model "]').first().click();
    await r.p.locator('[data-slot="popover-content"]').waitFor({ state: 'visible', timeout: 10000 });
    await r.p.waitForTimeout(300);
    const mActive = await measureDesktopRects(r.p);
    console.log('RSI_METRICS_ACTIVE_1280x720:', JSON.stringify(mActive));
    check(!!mActive.pop && !!mActive.composer && mActive.pop.bottom <= mActive.composer.top + 1, `active chat 1280x720: anchored above bottom composer (pop.bottom=${mActive.pop?.bottom}, composer.top=${mActive.composer?.top})`);
    check(!!mActive.pop && !!mActive.nav && mActive.pop.top >= mActive.nav.bottom - 1, `active chat 1280x720: clears top nav (pop.top=${mActive.pop?.top}, nav.bottom=${mActive.nav?.bottom})`);
    await shot(r.p, '1280x720-active-chat-open');
    await r.ctx.close();
  }

  // 2. Desktop 1440x900 dark + light (open)
  for (const scheme of ['dark', 'light']) {
    const r = await openChat(browser, base, { viewport: { width: 1440, height: 900 }, colorScheme: scheme }, true);
    await r.p.locator('button[aria-label^="Model "]').first().click();
    await r.p.locator('[data-slot="popover-content"]').waitFor({ state: 'visible', timeout: 10000 });
    await r.p.waitForTimeout(300);
    const m1440 = await measureDesktopRects(r.p);
    console.log(`RSI_METRICS_1440x900_${scheme}:`, JSON.stringify(m1440));
    check(!!m1440.pop && (!m1440.nav || m1440.pop.top >= m1440.nav.bottom - 1), `RSI 1440x900 ${scheme}: clears all top chrome (pop.top=${m1440.pop?.top}, nav.bottom=${m1440.nav?.bottom})`);
    const noComp = !m1440.composer || !m1440.pop || m1440.pop.bottom <= m1440.composer.top + 1 || m1440.pop.top >= m1440.composer.bottom - 1;
    check(noComp, `RSI 1440x900 ${scheme}: clears composer (pop=${m1440.pop?.top}..${m1440.pop?.bottom}, composer=${m1440.composer?.top}..${m1440.composer?.bottom})`);
    await shot(r.p, `1440x900-open-${scheme}`);
    await r.ctx.close();
  }

  // 1b. Desktop 1280x720 light (open)
  {
    const r = await openChat(browser, base, { viewport: { width: 1280, height: 720 }, colorScheme: 'light' }, true);
    await r.p.locator('button[aria-label^="Model "]').first().click();
    await r.p.locator('[data-slot="popover-content"]').waitFor({ state: 'visible', timeout: 10000 });
    await r.p.waitForTimeout(300);
    await shot(r.p, '1280x720-open-light');
    await r.ctx.close();
  }

  // 3. Mobile 390x844 portrait (dark + light + T3 favorites / provider / local views)
  for (const scheme of ['dark', 'light']) {
    const r = await openChat(browser, base, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: scheme }, true);
    await r.p.locator('button[aria-label^="Model "]').first().tap();
    await r.p.locator('[data-slot="drawer-content"]').waitFor({ state: 'visible', timeout: 10000 });
    await r.p.waitForTimeout(300);
    await shot(r.p, `390x844-open-${scheme}`);
    if (scheme === 'dark') {
      // Star 3 models so Favorites mirrors T3's mobile-picker-t3-ref-favorites.jpg
      const stars = r.p.locator('[data-slot="drawer-content"] [data-star-toggle]');
      const starCount = await stars.count();
      for (let i = 0; i < Math.min(3, starCount); i++) {
        await stars.nth(i).tap();
        await r.p.waitForTimeout(120);
      }
      await r.p.locator('[data-slot="drawer-content"] [data-rail-item="favorites"]').tap();
      await r.p.waitForTimeout(250);
      await shot(r.p, '390x844-favorites-dark');
      await r.p.locator('[data-slot="drawer-content"] [data-rail-item="cloud-alpha"]').tap();
      await r.p.waitForTimeout(250);
      await shot(r.p, '390x844-provider-dark');
      await r.p.locator('[data-slot="drawer-content"] [data-rail-item="local"]').tap();
      await r.p.waitForTimeout(250);
      await shot(r.p, '390x844-local-dark');
    }
    await r.ctx.close();
  }

  // 4. Mobile 568x320 landscape (dark + light)
  for (const scheme of ['dark', 'light']) {
    const r = await openChat(browser, base, { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: scheme }, true);
    await r.p.locator('button[aria-label^="Model "]').first().tap();
    await r.p.locator('[data-slot="drawer-content"]').waitFor({ state: 'visible', timeout: 10000 });
    await r.p.waitForTimeout(300);
    await shot(r.p, `568x320-open-${scheme}`);
    await r.ctx.close();
  }

  // 5. Tablet 820x1180 touch (light; dark already captured by runTabletTouch)
  {
    const r = await openChat(browser, base, { viewport: { width: 820, height: 1180 }, hasTouch: true, isMobile: true, colorScheme: 'light' }, true);
    await r.p.locator('button[aria-label^="Model "]').first().tap();
    await r.p.locator('[data-slot="popover-content"]').waitFor({ state: 'visible', timeout: 10000 });
    await r.p.waitForTimeout(300);
    await shot(r.p, '820x1180-tablet-touch-light');
    await r.ctx.close();
  }
}

async function runKeyboardOpen(browser, base) {
  // Keyboard-open mobile viewport (390x460 simulating iOS software keyboard) dark + light
  for (const scheme of ['dark', 'light']) {
    const r = await openChat(browser, base, { viewport: { width: 390, height: 460 }, isMobile: true, hasTouch: true, colorScheme: scheme }, true);
    await r.p.locator('button[aria-label^="Model "]').first().tap();
    await r.p.locator('[data-slot="drawer-content"]').waitFor({ state: 'visible', timeout: 10000 });
    await r.p.waitForTimeout(250);
    const searchInput = r.p.locator('[data-slot="drawer-content"] input[type="search"]');
    await searchInput.click();
    await searchInput.fill('qwen');
    await r.p.waitForTimeout(250);
    const kb = await r.p.evaluate(() => {
      const sheet = document.querySelector('[data-slot="drawer-content"]')?.getBoundingClientRect();
      const input = document.querySelector('[data-slot="drawer-content"] input[type="search"]');
      const ib = input?.getBoundingClientRect();
      const sheetEl = document.querySelector('[data-slot="drawer-content"]');
      const mainEl = sheetEl?.querySelector('.model-picker-mobile-main');
      const mb = mainEl?.getBoundingClientRect();
      const rowEls = [...document.querySelectorAll('[data-slot="drawer-content"] [role="menuitemradio"]')];
      const visibleRowCount = rowEls.filter((r) => { const b = r.getBoundingClientRect(); return b.top >= 0 && b.bottom <= 462 && b.height > 0; }).length;
      return {
        sheetTop: sheet ? Math.round(sheet.top) : -999,
        sheetH: sheet ? Math.round(sheet.height) : 0,
        sheetScroll: sheetEl ? Math.round(sheetEl.scrollTop) : -1,
        mainH: mb ? Math.round(mb.height) : 0,
        inputTop: ib ? Math.round(ib.top) : -1,
        inputBot: ib ? Math.round(ib.bottom) : -1,
        inputVisible: !!ib && ib.top >= 0 && ib.bottom <= 462,
        fontPx: input ? parseFloat(getComputedStyle(input).fontSize) : 0,
        rows: visibleRowCount,
      };
    });
    check(kb.sheetTop >= 0 && kb.sheetH > 0 && kb.sheetH <= 460, `keyboard-open 390x460 ${scheme}: sheet fits inside viewport without jumping off-screen (top=${kb.sheetTop}, h=${kb.sheetH})`);
    check(kb.inputVisible && kb.fontPx >= 16, `keyboard-open 390x460 ${scheme}: bottom Find a model pill visible & >= 16px (${JSON.stringify(kb)})`);
    const opts = await r.p.evaluate(() => [...document.querySelectorAll('[data-mobile-options] button')].map((b) => { const c = b.getBoundingClientRect(); return { h: Math.round(c.height), seen: c.top >= 0 && c.bottom <= 462 }; }));
    check(opts.length >= 1 && opts.every((o) => o.h >= 44 && o.seen), `keyboard-open 390x460 ${scheme}: the options stay in view while searching, 44px tall (${JSON.stringify(opts)})`);
    check(kb.rows >= 1, `keyboard-open 390x460 ${scheme}: search results remain visible (${kb.rows} rows)`);
    await shot(r.p, `390x460-keyboard-${scheme}`);
    await r.ctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    console.log(`FAIL: ${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const { child, base } = await startStub();
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await runDesktop(browser, base, { width: 1280, height: 720 }, 'dark');
    await runDesktop(browser, base, { width: 1280, height: 720 }, 'light');
    await runDesktop(browser, base, { width: 1440, height: 900 }, 'dark');
    await runMobile(browser, base, 'mobile-390x844', { width: 390, height: 844 }, 'dark');
    await runMobile(browser, base, 'mobile-390x844', { width: 390, height: 844 }, 'light');
    await runMobile(browser, base, 'mobile-320x568', { width: 320, height: 568 }, 'dark');
    await runMobile(browser, base, 'landscape-568x320', { width: 568, height: 320 }, 'dark');
    await runMobileProjectScope(browser, base);
    await runTabletTouch(browser, base);
    await runUnsignedSignIn5Sizes(browser, base);
    await runComputerUseWalkthrough(browser, base);
    await runShortPopover(browser, base);
    await runKeyboardOpen(browser, base);
    if (RSI) await runRsiMatrix(browser, base);
  } catch (e) {
    failed++;
    console.log(`FAIL: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    child.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2-model-picker-3col: all checks passed');
  process.exit(failed ? 1 : 0);
})();
