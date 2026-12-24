#!/usr/bin/env node
// Playwright verification + screenshots for #282 slice B at 390x844 (touch) and 1280x800.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = Number(process.env.QA_PORT || 31794);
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
  console.log(`SHOT: ${name}.png`);
};

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p) {
  // The stub server's session outlives one browser context, so a later viewport may open already signed in.
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill('qa-v2');
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.waitForTimeout(1500);
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.waitForTimeout(1000); }
}

const MODELS_WITH_DUPES = [
  { name: 'Synth3.5-4B-Q4_K_M.gguf', sizeGB: 4.1, loaded: false, labels: [], maxContext: 32768 },
  { name: 'Synth3.5-4B-Q6_K.gguf', sizeGB: 6.1, loaded: true, labels: [], maxContext: 32768 },
  { name: 'Fast-1B-Q4_K_M.gguf', sizeGB: 1.0, loaded: false, labels: [], maxContext: 16384 },
];

const CHAT_HISTORY = [
  { id: 'u1', role: 'user', content: 'Draft a short outline.', createdAt: 1 },
  {
    id: 'a1',
    role: 'assistant',
    content: 'Here is the first part of the outline before generation was stopped.',
    stopped: true,
    createdAt: 2,
  },
  { id: 'u2', role: 'user', content: 'Explain why this model answered.', createdAt: 3 },
  {
    id: 'a2',
    role: 'assistant',
    content: 'This reply includes reasoning and routing details.',
    model: 'Synthetic-27B',
    reasoning: '1. Checked the question.\n2. Selected the clearest explanation.',
    routingDecision: {
      offered: [{ id: 'fast', label: 'x' }, { id: 'smart', label: 'y' }, { id: 'code', label: 'z' }],
      scores: { fast: 0.11, smart: 0.8123, code: 0.0577 },
      selectedRole: 'smart',
      effectiveRole: 'smart',
      backend: 'decision-service',
      model: null,
      calibrated: false,
      latencyMs: 38,
      status: 'accepted',
      fallbackReason: null,
    },
    stats: { tokensPerSecond: 41.2, completionTokens: 18, elapsedMs: 900 },
    createdAt: 4,
  },
];

async function runViewport(browser, opts) {
  const tag = String(opts.viewport.width);
  const isMobile = !!opts.isMobile;
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  const pageErrors = [];
  p.on('pageerror', (e) => pageErrors.push(e.message));

  await p.route('**/api/models/installed', (route) =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(MODELS_WITH_DUPES) }),
  );

  await p.goto(BASE + '/');
  await p.waitForTimeout(600);
  await signIn(p);

  // 1. Long draft in composer (especially mobile 30dvh cap)
  const ta = p.locator('textarea[aria-label="Message"]');
  await ta.waitFor({ state: 'visible', timeout: 10000 });
  const longDraft = Array.from({ length: 25 }, (_, i) => `Line ${i + 1}: checking composer viewport height cap and internal scroll`).join('\n');
  await ta.fill(longDraft);
  await p.waitForTimeout(250);
  const taHeight = await ta.evaluate((el) => Math.round(el.getBoundingClientRect().height));
  const taScrolls = await ta.evaluate((el) => el.scrollHeight > el.clientHeight);
  if (isMobile) {
    check(taHeight <= Math.ceil(844 * 0.31) && taScrolls, `${tag}: mobile composer capped at ~30dvh (${taHeight}px) and scrolls (${taScrolls})`);
    await shot(p, `${tag}-composer-long`);
  } else {
    check(taHeight <= 385 && taScrolls, `${tag}: desktop composer capped at <=384px (${taHeight}px) and scrolls (${taScrolls})`);
  }
  await ta.fill('');
  await p.waitForTimeout(150);

  // 2. Open model picker and check disambiguation
  const chip = p.locator('button[aria-label^="Model "]').first();
  if (isMobile) await chip.tap(); else await chip.click();
  const menuContainer = isMobile ? p.locator('[role="dialog"]') : p.locator('[role="menu"]');
  await menuContainer.waitFor({ state: 'visible', timeout: 5000 });
  await p.waitForTimeout(300);
  const items = await menuContainer.locator('[role="menuitemradio"]').allInnerTexts();
  // The phone sheet's rows are the name alone (8e82e41b4); a wide screen also shows each file's size.
  check(
    items.some((t) => t.includes('Synth3.5-4B-Q4_K_M') && (isMobile || t.includes('4.1 GB')))
    && items.some((t) => t.includes('Synth3.5-4B-Q6_K') && (isMobile || t.includes('6.1 GB'))),
    `${tag}: model picker disambiguates shared display names by quantisation`,
  );
  await shot(p, `${tag}-model-picker`);
  await p.keyboard.press('Escape');
  await p.waitForTimeout(250);

  // 3. Open a chat with a stopped reply, Links header, Reasoning, and Why this model?
  await p.route('**/api/chats/*/history', (route) => {
    if (route.request().method() === 'GET') {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ history: CHAT_HISTORY, revision: 'r1' }),
      });
    }
    return route.continue();
  });

  // Navigate to qa-c1 (which has a backlink from qa-c2 when QA_FRAMING=1)
  await p.goto(BASE + '/#/chat/qa-c1');
  await p.waitForSelector('[data-role="assistant"]', { timeout: 10000 });
  await p.waitForTimeout(400);

  // Check Links header control
  const linksBtn = p.locator('button[aria-label^="Links in this chat"]');
  await linksBtn.waitFor({ state: 'visible', timeout: 5000 });
  const linksTitle = await linksBtn.getAttribute('title');
  check(Boolean(linksTitle && linksTitle.startsWith('Links in this chat')), `${tag}: Links button has aria-label & title (${linksTitle})`);
  await shot(p, `${tag}-chat-header-links`);

  // Check stopped reply marker
  const stoppedMarker = p.locator('[data-stopped="true"]').first();
  await stoppedMarker.scrollIntoViewIfNeeded();
  await p.waitForTimeout(200);
  const stoppedVisible = await stoppedMarker.isVisible();
  const stoppedText = await stoppedMarker.innerText().catch(() => '');
  check(stoppedVisible && /You stopped this reply\./.test(stoppedText), `${tag}: stopped content reply shows distinct marker`);
  await shot(p, `${tag}-stopped-reply`);

  // Check Reasoning + Why this model?
  const reasoningTrigger = p.getByRole('button', { name: 'Reasoning' });
  const whyTrigger = p.getByRole('button', { name: 'Why this model?' });
  await whyTrigger.scrollIntoViewIfNeeded();
  await p.waitForTimeout(200);
  check(await reasoningTrigger.isVisible(), `${tag}: Reasoning trigger visible`);
  check(await whyTrigger.isVisible(), `${tag}: Why this model? trigger visible`);
  await whyTrigger.click();
  await p.waitForTimeout(200);
  await shot(p, `${tag}-reasoning-why`);

  check(pageErrors.length === 0, `${tag}: 0 pageerrors (${pageErrors.join(' | ') || 'none'})`);
  await ctx.close();
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`${DIST} has no index.html: run npm run build first`);
    process.exit(1);
  }
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, QA_FRAMING: '1', QA_PER_CHAT_MODEL: '1' },
    stdio: 'ignore',
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    await runViewport(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
    await runViewport(browser, { viewport: { width: 1280, height: 800 } });
  } catch (e) {
    fail(`playwright run threw: ${e && e.message}`);
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} check(s) failed` : 'v2-polish-282b: all checks passed');
  process.exit(failed ? 1 : 0);
})();
