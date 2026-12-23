#!/usr/bin/env node
// Playwright verification, BEFORE/AFTER benchmark, and 6-viewport polish capture for #4201:
// Sidebar All chats list virtualization on a synthetic 1,300-chat account.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const SHOTS = process.env.QA_SHOTS || process.env.QA_OUT || '';
const ALLOW_BEFORE = process.env.QA_ALLOW_BEFORE === '1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let failed = 0;
const check = (ok, msg) => {
  if (!ok) failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};

const freePort = () =>
  new Promise((res, rej) => {
    const s = net.createServer();
    s.once('error', rej);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => res(port));
    });
  });

async function startStub() {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base };
    } catch { /* wait */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  child.kill();
  throw new Error('stub server did not start');
}

const stopStub = (child) => new Promise((r) => { child.once('exit', r); child.kill(); });

const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  const file = path.join(SHOTS, `${name}.png`);
  await p.screenshot({ path: file, fullPage: false });
  console.log(`SHOT: ${file}`);
};

function buildSyntheticWorkspace() {
  const now = Date.now();
  const chats = [];
  for (let i = 1; i <= 5; i++) {
    const num = String(i).padStart(2, '0');
    chats.push({
      id: `pin-${num}`,
      title: `Pinned synthetic chat ${num}`,
      pinned: true,
      archived: false,
      updatedAt: now - i * 60_000,
      createdAt: now - i * 120_000,
      messages: [{ role: 'user', content: `Synthetic pinned message ${num}` }],
    });
  }
  for (let i = 1; i <= 1295; i++) {
    const num = String(i).padStart(4, '0');
    chats.push({
      id: `syn-${num}`,
      title: `Synthetic chat ${num}`,
      pinned: false,
      archived: false,
      updatedAt: now - (i + 10) * 60_000,
      createdAt: now - (i + 20) * 60_000,
      messages: [{ role: 'user', content: `Synthetic topic ${num}` }],
    });
  }
  return {
    projects: [
      {
        id: 'proj-syn-1',
        name: 'Synthetic project',
        archived: false,
        files: [],
        chats: [],
        updatedAt: now - 5_000,
      },
    ],
    freeChats: chats,
    chats,
  };
}

async function installSyntheticRoutes(ctx, state) {
  const ws = buildSyntheticWorkspace();
  await ctx.route('**/api/workspace', async (route) => {
    const req = route.request();
    if (req.method() === 'GET') {
      if (state) state.wsFulfilledAt = Date.now();
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(ws),
      });
      return;
    }
    await route.continue();
  });
  await ctx.route('**/api/freechats', async (route) => {
    if (route.request().method() === 'POST') {
      let body = {};
      try { body = route.request().postDataJSON() || {}; } catch { /* ignore */ }
      if (Array.isArray(body.chats)) {
        ws.freeChats = body.chats;
        ws.chats = body.chats;
      }
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ ok: true }) });
      return;
    }
    await route.continue();
  });
  await ctx.route('**/api/freechats/*', async (route) => {
    if (route.request().method() === 'DELETE') {
      const m = route.request().url().match(/\/api\/freechats\/([^/?#]+)/);
      const id = m ? decodeURIComponent(m[1]) : '';
      ws.freeChats = ws.freeChats.filter((c) => c.id !== id);
      ws.chats = ws.freeChats;
      await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ ok: true }) });
      return;
    }
    await route.continue();
  });
  await ctx.route('**/api/chats/*/move', async (route) => {
    const url = route.request().url();
    const m = url.match(/\/chats\/([^/]+)\/move/);
    const id = m ? decodeURIComponent(m[1]) : '';
    let body = {};
    try { body = route.request().postDataJSON() || {}; } catch { /* ignore */ }
    const targetProjectId = body.projectId || null;
    const idx = ws.freeChats.findIndex((c) => c.id === id);
    if (idx >= 0 && targetProjectId) {
      const [moved] = ws.freeChats.splice(idx, 1);
      const proj = ws.projects.find((pr) => pr.id === targetProjectId);
      if (proj) proj.chats.unshift(moved);
    }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ ok: true, from: null }),
    });
  });
}

async function signIn(p) {
  await p.locator('textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await p.locator('textarea').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-member');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1000);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await p.waitForTimeout(600);
  }
}

async function measureSidebar(p) {
  return p.evaluate(async () => {
    const section = document.querySelector('section[aria-label="All chats"]');
    const scroller = document.querySelector('.side-scroll');
    if (!section || !scroller) return { missing: true };
    const mountedLinks = section.querySelectorAll('a[href^="#/chat/"]').length;
    const sectionDomNodes = section.querySelectorAll('*').length;
    const totalDomNodes = document.querySelectorAll('*').length;
    const scrollHeight = scroller.scrollHeight;
    const clientHeight = scroller.clientHeight;
    const maxScroll = Math.max(0, scrollHeight - clientHeight);
    const listEl = section.querySelector('[role="list"]');
    const listItems = section.querySelectorAll('[role="listitem"]');
    const firstPos = listItems[0]?.getAttribute('aria-posinset') || null;
    const firstSetSize = listItems[0]?.getAttribute('aria-setsize') || null;

    // Measure scroll FPS over 45 animation frames scrolling smoothly through the list.
    const deltas = [];
    const totalFrames = 45;
    let prev = performance.now();
    for (let f = 1; f <= totalFrames; f++) {
      scroller.scrollTop = Math.round((maxScroll * 0.6 * f) / totalFrames);
      await new Promise((r) => requestAnimationFrame(r));
      const now = performance.now();
      deltas.push(now - prev);
      prev = now;
    }
    const mountedLinksMidScroll = section.querySelectorAll('a[href^="#/chat/"]').length;
    const midItems = section.querySelectorAll('[role="listitem"]');
    const midPos = midItems[0]?.getAttribute('aria-posinset') || null;
    scroller.scrollTop = 0;
    await new Promise((r) => requestAnimationFrame(r));
    await new Promise((r) => requestAnimationFrame(r));

    const sumMs = deltas.reduce((a, b) => a + b, 0);
    const avgMs = sumMs / deltas.length;
    const sorted = [...deltas].sort((a, b) => b - a);
    const maxFrameMs = sorted[0] || 0;
    const p90FrameMs = sorted[Math.floor(sorted.length * 0.1)] || avgMs;
    return {
      mountedLinks,
      mountedLinksMidScroll,
      sectionDomNodes,
      totalDomNodes,
      scrollHeight,
      clientHeight,
      hasRoleList: Boolean(listEl),
      listItemCount: listItems.length,
      firstPos,
      firstSetSize,
      midPos,
      layoutRecalcMs: (() => {
        const t0 = performance.now();
        for (let i = 0; i < 10; i++) {
          section.style.paddingBottom = i % 2 ? '1px' : '0px';
          void scroller.scrollHeight;
        }
        section.style.paddingBottom = '';
        return Number((performance.now() - t0).toFixed(2));
      })(),
      avgFps: Number((1000 / Math.max(1, avgMs)).toFixed(1)),
      p10Fps: Number((1000 / Math.max(1, p90FrameMs)).toFixed(1)),
      minFps: Number((1000 / Math.max(1, maxFrameMs)).toFixed(1)),
      maxFrameMs: Number(maxFrameMs.toFixed(1)),
      frameCount: deltas.length,
    };
  });
}

const VIEWPORTS = [
  { name: '1280x720-dark', opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'dark' }, mobile: false },
  { name: '1280x720-light', opts: { viewport: { width: 1280, height: 720 }, colorScheme: 'light' }, mobile: false },
  { name: '1440x900-dark', opts: { viewport: { width: 1440, height: 900 }, colorScheme: 'dark' }, mobile: false },
  { name: '390x844-dark', opts: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }, mobile: true },
  { name: '568x320-dark', opts: { viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }, mobile: true },
  { name: '820x1180-touch-dark', opts: { viewport: { width: 820, height: 1180 }, isMobile: false, hasTouch: true, colorScheme: 'dark' }, mobile: false },
  { name: '390x520-keyboard-open-dark', opts: { viewport: { width: 390, height: 520 }, isMobile: true, hasTouch: true, colorScheme: 'dark' }, mobile: true },
];

(async () => {
  const { child, base } = await startStub();
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    for (const vp of VIEWPORTS) {
      const ctx = await browser.newContext(vp.opts);
      const routeState = { wsFulfilledAt: 0 };
      await installSyntheticRoutes(ctx, routeState);
      const p = await ctx.newPage();
      await p.goto(`${base}/#/chat`, { waitUntil: 'domcontentloaded' });
      await signIn(p);
      routeState.wsFulfilledAt = 0;
      const tNavStart = Date.now();
      await p.goto(`${base}/#/chat`, { waitUntil: 'domcontentloaded' });
      if (vp.mobile) {
        await p.waitForTimeout(600);
      } else {
        await p.locator('section[aria-label="All chats"] a[href^="#/chat/"]').first().waitFor({ state: 'attached', timeout: 15000 }).catch(() => {});
      }
      const initialRenderMs = routeState.wsFulfilledAt ? Math.max(1, Date.now() - routeState.wsFulfilledAt) : Math.max(1, Date.now() - tNavStart);
      if (!vp.mobile) await p.waitForTimeout(300);

      if (vp.mobile) {
        const moreBtn = p.locator('main [data-menu-button], button[aria-label="More"]').first();
        if (await moreBtn.count()) {
          await moreBtn.click();
          await p.waitForTimeout(500);
        }
        const mobileMounted = await p.locator('section[aria-label="All chats"] a[href^="#/chat/"]').count();
        let mobileMidMounted = mobileMounted;
        if (!ALLOW_BEFORE) {
          mobileMidMounted = await p.evaluate(async () => {
            const sc = document.querySelector('.phone-menu-scroll, .more-scroll');
            if (!sc) return -1;
            sc.scrollTop = Math.round(sc.scrollHeight * 0.5);
            await new Promise((r) => requestAnimationFrame(r));
            await new Promise((r) => requestAnimationFrame(r));
            const n = document.querySelectorAll('section[aria-label="All chats"] a[href^="#/chat/"]').length;
            sc.scrollTop = 0;
            await new Promise((r) => requestAnimationFrame(r));
            return n;
          });
          check(mobileMounted > 0 && mobileMounted <= 80, `${vp.name}: mobile drawer virtualized at top (${mobileMounted} links mounted)`);
          check(mobileMidMounted > 0 && mobileMidMounted <= 80, `${vp.name}: mobile drawer virtualized mid-scroll (${mobileMidMounted} links mounted)`);
          if (vp.name === '390x844-dark') {
            await p.evaluate(async () => {
              const sc = document.querySelector('.phone-menu-scroll, .more-scroll');
              if (sc) sc.scrollTop = Math.round(sc.scrollHeight * 0.5);
              await new Promise((r) => requestAnimationFrame(r));
              await new Promise((r) => requestAnimationFrame(r));
            });
            await shot(p, '390x844-dark-scrolled');
            await p.evaluate(async () => {
              const sc = document.querySelector('.phone-menu-scroll, .more-scroll');
              if (sc) sc.scrollTop = 0;
              await new Promise((r) => requestAnimationFrame(r));
            });
          }
        } else {
          console.log(`INFO: ${vp.name}: mobileMounted=${mobileMounted}`);
        }
        await shot(p, vp.name);
        await ctx.close();
        continue;
      }

      if (vp.opts.colorScheme === 'light') {
        await p.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
      }
      const expandBtn = p.locator('.slim-menu [aria-expanded="false"]').first();
      if (await expandBtn.count()) {
        await expandBtn.click();
        await p.waitForTimeout(350);
      }
      await p.locator('section[aria-label="All chats"] a[href^="#/chat/"]').first().waitFor({ state: 'visible', timeout: 15000 });
      await p.waitForTimeout(300);

      if (vp.name === '1280x720-dark') {
        const m = await measureSidebar(p);
        m.initialRenderMs = initialRenderMs;
        console.log(`METRICS_JSON:${JSON.stringify(m)}`);
        await shot(p, vp.name);

        if (!ALLOW_BEFORE) {
          check(m.mountedLinks <= 80 && m.mountedLinks >= 10, `1280x720-dark: mountedLinks virtualized (${m.mountedLinks})`);
          check(m.mountedLinksMidScroll <= 80 && m.mountedLinksMidScroll >= 10, `1280x720-dark: mid-scroll mountedLinks virtualized (${m.mountedLinksMidScroll})`);
          check(m.sectionDomNodes < 900, `1280x720-dark: sectionDomNodes bounded (${m.sectionDomNodes})`);
          check(m.hasRoleList && m.firstSetSize === '1295' && m.firstPos === '1', `1280x720-dark: screen-reader semantics (role=list, setsize=${m.firstSetSize}, pos=${m.firstPos})`);
          check(Number(m.midPos) > 100, `1280x720-dark: mid-scroll posinset advances (${m.midPos})`);

          // 1. Keyboard navigation: focus first recent row, press ArrowDown 5 times, End, Home.
          const firstRecent = p.locator('[data-virtual-chat-list] a[href^="#/chat/"]').first();
          await firstRecent.focus();
          for (let k = 0; k < 5; k++) {
            await p.keyboard.press('ArrowDown');
            await p.waitForTimeout(40);
          }
          const afterDown = await p.evaluate(() => document.activeElement?.closest('[data-chat-row]')?.getAttribute('data-chat-row') || '');
          check(afterDown === 'syn-0006', `keyboard ArrowDown x5 reaches syn-0006 (got ${afterDown})`);

          await p.keyboard.press('End');
          await p.waitForTimeout(180);
          const afterEnd = await p.evaluate(() => ({
            id: document.activeElement?.closest('[data-chat-row]')?.getAttribute('data-chat-row') || '',
            pos: document.activeElement?.closest('[role="listitem"]')?.getAttribute('aria-posinset') || '',
          }));
          check(afterEnd.id === 'syn-1295' && afterEnd.pos === '1295', `keyboard End reaches syn-1295 pos 1295 (got ${JSON.stringify(afterEnd)})`);

          await p.keyboard.press('Home');
          await p.waitForTimeout(180);
          const afterHome = await p.evaluate(() => document.activeElement?.closest('[data-chat-row]')?.getAttribute('data-chat-row') || '');
          check(afterHome === 'syn-0001', `keyboard Home returns to syn-0001 (got ${afterHome})`);

          // 2. ⌘K search + scroll-to-active deep chat (#800).
          await p.locator('button[data-rail-search]').click();
          const palInput = p.locator('[data-slot="dialog-content"] input').first();
          await palInput.waitFor({ state: 'visible', timeout: 5000 });
          await palInput.fill('Synthetic chat 0800');
          await p.waitForTimeout(250);
          await p.keyboard.press('Enter');
          await p.waitForTimeout(400);
          const activeRow = p.locator('[data-chat-row="syn-0800"] a[aria-current="page"]');
          const activeVisible = await activeRow.isVisible().catch(() => false);
          check(activeVisible, '⌘K jump to syn-0800 scrolls sidebar to active chat and marks aria-current=page');
          await shot(p, '1280x720-dark-scrolled-active');

          // 3. Filing (Move to project) via row menu on active row.
          const rowBox = p.locator('[data-chat-row="syn-0800"]');
          await rowBox.hover();
          const menuBtn = rowBox.locator('button').last();
          await menuBtn.click();
          await p.waitForTimeout(200);
          const moveTrigger = p.getByRole('menuitem', { name: /Move to project/i }).first();
          if (await moveTrigger.count()) {
            await moveTrigger.hover();
            await p.waitForTimeout(200);
          }
          const projBtn = p.getByRole('menuitem', { name: /Synthetic project/i }).first();
          const canFile = (await projBtn.count()) > 0;
          if (canFile) {
            await projBtn.click();
            await p.waitForTimeout(300);
          } else {
            await p.keyboard.press('Escape');
          }
          check(canFile, 'ChatRowMenu Move to project works on virtualized row');

          // 4. Scroll position preserved when clicking a visible row (no jump back to top).
          const scrollBeforeClick = await p.evaluate(() => document.querySelector('.side-scroll')?.scrollTop ?? 0);
          const neighborRow = p.locator('[data-chat-row="syn-0799"] a').first();
          if (await neighborRow.count()) {
            await neighborRow.click();
            await p.waitForTimeout(250);
          }
          const scrollAfterClick = await p.evaluate(() => document.querySelector('.side-scroll')?.scrollTop ?? 0);
          check(Math.abs(scrollAfterClick - scrollBeforeClick) <= 40 && scrollAfterClick > 500, `scroll position preserved on chat navigation (before=${scrollBeforeClick}, after=${scrollAfterClick})`);

          // 5. Rename via ChatRowMenu on virtualized row.
          const renameBox = p.locator('[data-chat-row="syn-0799"]');
          await renameBox.hover();
          await renameBox.locator('button').last().click();
          await p.waitForTimeout(150);
          const renameItem = p.getByRole('menuitem', { name: /Rename/i }).first();
          await renameItem.click();
          const renameInput = renameBox.locator('input').first();
          await renameInput.waitFor({ state: 'visible', timeout: 3000 });
          await renameInput.fill('Renamed virtual chat 0799');
          await renameInput.press('Enter');
          await p.waitForTimeout(200);
          const renamedText = await renameBox.innerText();
          check(renamedText.includes('Renamed virtual chat 0799'), `rename works on virtualized row (got: ${renamedText.slice(0, 60)})`);

          // 6. Delete via ChatRowMenu + confirm dialog on virtualized row.
          await renameBox.hover();
          await renameBox.locator('button').last().click();
          await p.waitForTimeout(150);
          await p.getByRole('menuitem', { name: /Delete/i }).first().click();
          await p.waitForTimeout(150);
          const confirmBtn = p.locator('[role="alertdialog"] button, [data-slot="dialog-content"] button').filter({ hasText: /Delete/i }).last();
          await confirmBtn.click();
          await p.waitForTimeout(250);
          const deletedStillThere = await p.locator('[data-chat-row="syn-0799"]').count();
          check(deletedStillThere === 0, `delete removes virtualized row (count=${deletedStillThere})`);
        }
      } else {
        const mounted = await p.locator('section[aria-label="All chats"] a[href^="#/chat/"]').count();
        if (!ALLOW_BEFORE) {
          check(mounted > 0 && mounted <= 90, `${vp.name}: mounted links virtualized (${mounted})`);
        }
        await shot(p, vp.name);
      }
      await ctx.close();
    }
  } finally {
    await browser.close();
    await stopStub(child);
  }
  console.log(`SUMMARY: failed=${failed}`);
  process.exit(failed > 0 && !ALLOW_BEFORE ? 1 : 0);
})();
