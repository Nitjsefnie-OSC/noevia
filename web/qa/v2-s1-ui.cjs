#!/usr/bin/env node
// Playwright verification for S1-UI (#247, #248, #249, #250, #251, #252):
// - 1.1: Composer toolbar single-row check (model picker top == paperclip top) at 360, 480, 640, 768, 1024 px (sidebar closed and open)
// - 1.2 + 1.4: Models tab with fixture Chat models, Failed to load row, collapsed->expanded Helper models, and TelemetryStrip (null gpuPercent)
// - 1.3 + 1.5: Connections (merged single machine card, real host names, plain status labels, cloud unoffered warning + local fallback)
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31782);
const SHOTS = process.env.QA_SHOTS || process.env.QA_SCREENSHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;

let failed = 0;
const pass = (m) => console.log(`PASS: ${m}`);
const fail = (m) => { failed++; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`), fullPage: false });
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

async function setDesktopSidebar(p, open) {
  const collapseBtn = p.locator('button[aria-label*="Collapse"], button[aria-label*="Hide"]').first();
  const expandBtn = p.locator('button[aria-label*="Expand"], button[aria-label*="Show"]').first();
  if (open) {
    if (await expandBtn.count() && await expandBtn.isVisible()) { await expandBtn.click(); await p.waitForTimeout(250); }
  } else {
    if (await collapseBtn.count() && await collapseBtn.isVisible()) { await collapseBtn.click(); await p.waitForTimeout(250); }
  }
}

async function measureToolbar(p) {
  return p.evaluate(() => {
    const attach = document.querySelector('button[aria-label*="Attach"]');
    const composer = attach ? attach.closest('.rounded-xl') : null;
    // The Chat | Task switch is gone (L38 PR 7a): the toolbar row is measured against the model picker, the control on the right of the same row.
    const candidates = [document.querySelector('[data-control="model"] button')].filter(Boolean);
    const visibleToggle = candidates.find((el) => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && getComputedStyle(el).display !== 'none';
    });
    if (!attach || !visibleToggle || !composer) {
      return { ok: false, hasAttach: !!attach, hasToggle: !!visibleToggle, hasComposer: !!composer };
    }
    const ar = attach.getBoundingClientRect();
    const tr = visibleToggle.getBoundingClientRect();
    const cr = composer.getBoundingClientRect();
    const sendBtn = composer.querySelector('button[aria-label="Send"]');
    const sr = sendBtn ? sendBtn.getBoundingClientRect() : null;
    return {
      ok: true,
      vw: window.innerWidth,
      composerW: Math.round(cr.width * 10) / 10,
      toggleKind: 'model',
      paperclipTop: Math.round(ar.top * 10) / 10,
      toggleTop: Math.round(tr.top * 10) / 10,
      topDiff: Math.round(Math.abs(tr.top - ar.top) * 10) / 10,
      sendInsideComposer: sr ? sr.right <= cr.right + 1 : true,
    };
  });
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', QA_PER_CHAT_MODEL: '1', QA_CHATGPT: '1' },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: 'dark' });
    const p = await ctx.newPage();
    await p.goto(BASE + '/');
    await p.waitForTimeout(800);
    await signIn(p);
    await p.waitForSelector('button[aria-label*="Attach"]', { timeout: 10000 });

    // ── 1.1 Composer toolbar across 360/480/640/768/1024 (sidebar closed & open) ────────
    const measurements = [];
    for (const w of [360, 480, 640, 768, 1024]) {
      await p.setViewportSize({ width: w, height: 800 });
      await p.waitForTimeout(250);
      for (const sidebar of ['closed', 'open']) {
        if (w >= 768) {
          await setDesktopSidebar(p, sidebar === 'open');
        } else {
          const closeSheet = p.locator('[data-slot="sheet-close"]');
          if (await closeSheet.count() && await closeSheet.isVisible()) { await closeSheet.click(); await p.waitForTimeout(200); }
          if (sidebar === 'open') {
            const hist = p.locator('button[aria-label*="Chats"], button[aria-label*="History"], button[aria-label*="sidebar" i], button[aria-label*="menu" i]').first();
            if (await hist.count() && await hist.isVisible()) { await hist.click(); await p.waitForTimeout(250); }
          }
        }
        const m = await measureToolbar(p);
        measurements.push({ width: w, sidebar, ...m });
        check(m.ok && m.topDiff <= 2 && m.sendInsideComposer, `1.1 composer w=${w} sidebar=${sidebar} (${m.toggleKind}, composerW=${m.composerW}, paperclipTop=${m.paperclipTop}, toggleTop=${m.toggleTop}, diff=${m.topDiff}, sendIn=${m.sendInsideComposer})`);
        await shot(p, `after-composer-${w}-${sidebar}`);
        if (w < 768 && sidebar === 'open') {
          await p.keyboard.press('Escape');
          await p.waitForTimeout(200);
        }
      }
    }
    if (SHOTS) fs.writeFileSync(path.join(SHOTS, 'after-composer-measurements.json'), JSON.stringify(measurements, null, 2));

    // The Chat | Task switch (segmented control and collapsed menu) is no longer drawn at any width.
    await p.setViewportSize({ width: 480, height: 800 });
    await p.waitForTimeout(200);
    check(await p.locator('button[data-mode-trigger], [role="radiogroup"][aria-label="What the next message does"]').count() === 0, '1.1 no Chat | Task switch at w=480');
    check(!(await p.locator('body').innerText()).includes('Task runs inside a project'), '1.1 no "Task runs inside a project" banner');

    // ── 1.2 + 1.4 Models tab + Telemetry strip with fixtures ────────────────────────────
    await p.setViewportSize({ width: 1280, height: 900 });
    await p.route('**/api/models/installed', (route) => route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify([
        { name: 'alpha-27b-q4', sizeGB: 15.2, loaded: true, labels: ['vision'], maxContext: 131072, suggested: false, kind: 'chat', chatCapable: true, servable: true },
        { name: 'beta-9b-q4', sizeGB: 5.4, loaded: false, labels: [], maxContext: 65536, suggested: false, kind: 'chat', chatCapable: true, servable: true },
        { name: 'broken-mini-q4', sizeGB: 4.1, loaded: false, failed: true, exitCode: 1, failedReason: 'Router exit_code 1: out of memory', labels: [], maxContext: 32768, suggested: false, kind: 'chat', chatCapable: true, servable: false },
        { name: 'unsupported-chat-q4', sizeGB: 6.2, loaded: false, failed: false, loadProblem: 'engine_unsupported', loadProblemReason: "This model's type ('mamba2') isn't supported by the current engine yet.", labels: [], maxContext: 65536, suggested: false, kind: 'chat', chatCapable: true, servable: false },
        { name: 'dspark-alpha-27b', sizeGB: 0.9, loaded: false, labels: [], maxContext: 8192, suggested: false, kind: 'drafter', targetModel: 'alpha-27b-q4', chatCapable: false, servable: false },
        { name: 'vec-index-v2', sizeGB: 0.6, loaded: true, labels: ['embedding'], maxContext: 8192, suggested: false, kind: 'embedding', chatCapable: false, servable: false, sidecarProtected: true },
        { name: 'bge-reranker-v2', sizeGB: 0.5, loaded: true, labels: ['reranker'], maxContext: 4096, suggested: false, kind: 'reranker', chatCapable: false, servable: false },
        { name: 's1-auto-router', sizeGB: 1.1, loaded: true, labels: [], maxContext: 8192, suggested: false, kind: 'decision', system: true, chatCapable: false, servable: false },
      ]),
    }));
    await p.route('**/api/stats', (route) => route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({ up: true, tokensPerSecond: null, timeToFirstToken: null, requestCount: 0, cpuPercent: null, gpuPercent: null, vramGb: null, memoryGb: 9.7 }),
    }));
    await p.route('**/api/models/machines*', (route) => route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({
        machines: [
          { id: 'local', builtIn: true, name: null, address: '10.250.0.133', services: ['chatFast', 'chatSmart', 'chatCode'] },
          { id: 'm-gpu', name: 'GpuNode', address: '10.250.0.133', services: ['embedding', 'decision'] },
        ],
        services: [
          { id: 'chatFast', mode: 'chat', machine: 'local', model: 'beta-9b-q4' },
          { id: 'chatSmart', mode: 'chat', machine: 'local', model: 'alpha-27b-q4' },
          { id: 'chatCode', mode: 'chat', machine: 'local', model: 'broken-mini-q4' },
          { id: 'embedding', mode: 'reindex', machine: 'm-gpu', model: 'vec-index-v2' },
          { id: 'decision', mode: 'runtime', machine: 'm-gpu', model: 's1-auto-router' },
        ],
        health: { services: {}, machines: { local: 'up', 'm-gpu': 'up' } },
      }),
    }));
    await p.route('**/api/routing-mode', (route) => route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({
        enabled: true,
        mode: 'hybrid',
        storedMode: 'hybrid',
        whenSensitive: 'ask',
        allowed: ['local', 'hybrid', 'cloud'],
        admin: true,
        cloud: { providerId: 'qa-gpt', fast: 'qa-gpt-a', smart: 'gpt-missing-model', code: '' },
      }),
    }));
    await p.route('**/api/providers/chatgpt', (route) => route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({ state: 'connected', account: { email: 'qa.tester@example.com', plan: 'Plus' } }),
    }));

    await p.goto(BASE + '/#/engine');
    await p.waitForSelector('[data-model="alpha-27b-q4"]', { timeout: 10000 });
    await p.waitForTimeout(400);

    const modelsText = await p.locator('main').textContent();
    check(/GpuNode · Engine up/.test(modelsText), '1.4 telemetry strip prefixes engine host from machines data');
    check(/No active reply/.test(modelsText), '1.3/1.4 telemetry strip replaces bare idle with No active reply');
    check(/GPU: not measured yet/.test(modelsText), '1.4 telemetry strip replaces bare dash with GPU: not measured yet');
    check(/Engine process memory/.test(modelsText), '1.4 telemetry strip renames Memory to Engine process memory');
    const brokenRow = p.locator('[data-model="broken-mini-q4"]');
    const unsupRow = p.locator('[data-model="unsupported-chat-q4"]');
    const brokenText = await brokenRow.count() ? await brokenRow.textContent() : '';
    const unsupText = await unsupRow.count() ? await unsupRow.textContent() : '';
    check(await brokenRow.count() === 1 && (await brokenRow.getAttribute('data-helper')) === null && /Failed to load/.test(brokenText) && /out of memory/.test(brokenText), '1.2 failed chat model (servable:false) stays in Chat models with Failed to load and reason');
    check(await unsupRow.count() === 1 && (await unsupRow.getAttribute('data-helper')) === null && /Failed to load/.test(unsupText) && /isn't supported by the current engine yet/.test(unsupText), '1.2 engine_unsupported chat model (servable:false) stays in Chat models with Failed to load and reason');
    check(await p.locator('[data-model="dspark-alpha-27b"]').count() === 0, '1.2 Helper models collapsed by default');
    await shot(p, 'after-models-telemetry');

    // Expand Helper models
    await p.locator('button[aria-controls="v2-models-helpers-list"]').click();
    await p.waitForTimeout(250);
    await p.locator('#v2-models-helpers-list').scrollIntoViewIfNeeded();
    await p.waitForTimeout(150);
    const expandedText = await p.locator('#v2-models-helpers-list').textContent();
    check(/Speeds up alpha-27b-q4/.test(expandedText) && /Search index/.test(expandedText) && /Reranker/.test(expandedText) && /Decisions/.test(expandedText), '1.2 expanded Helper models show plain badges');
    await shot(p, 'after-models-helpers-expanded');

    // ── 1.3 + 1.5 Connections (Machines + Who answers what) ─────────────────────────────
    await p.locator('nav [data-section="connections"]').click();
    await p.waitForSelector('section[aria-labelledby="v2-conn-who"]', { timeout: 10000 });
    await p.waitForTimeout(400);

    const machText = await p.locator('section[aria-labelledby="v2-conn-machines"]').textContent();
    const whoText = await p.locator('section[aria-labelledby="v2-conn-who"]').textContent();
    const machineCards = await p.locator('section[aria-labelledby="v2-conn-machines"] li').count();
    check(machineCards === 1, `1.3 duplicate local+GpuNode sharing address merged into 1 card (got ${machineCards})`);
    check(!/This machine|This server|not on this page yet/i.test(machText) && !/This machine|This server/i.test(whoText), '1.3 no This machine, This server, or assignNote rendered');
    check(/Status:\s*reachable/i.test(machText), '1.3 machine health status labeled Status: reachable');
    check(/Not offered on this account — pick another/.test(whoText), '1.5 unoffered cloud model warning rendered in Who answers what');
    check(/else:\s*alpha-27b-q4 on GpuNode/.test(whoText), '1.5 local fallback rendered under cloud row');
    await p.locator('section[aria-labelledby="v2-conn-machines"]').scrollIntoViewIfNeeded();
    await p.waitForTimeout(200);
    await shot(p, 'after-connections-machines-who');
  } catch (e) {
    fail(`v2-s1-ui threw: ${e && e.stack ? e.stack : e}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2-s1-ui: all checks passed');
  process.exit(failed ? 1 : 0);
})();
