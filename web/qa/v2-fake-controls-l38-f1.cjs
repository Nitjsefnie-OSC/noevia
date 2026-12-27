#!/usr/bin/env node
// L38 PR 1 "Remove fake controls from production". Playwright at 1440x900 and 390x844 (touch, mobile UA) against the built app and the synthetic stub
// server with the Agents backend ON and "Show unfinished features" ON (the setting that used to bring in the sample data). Checks: no sample or preview
// text on Agents or on Chat home; one real task composer with no project picker; a task starts with no project field and the approval mode is sent;
// the + menu has no inert entries; no Remote browser tab while the server does not offer it. Screenshots when QA_SHOTS is set.
//   npm run build && QA_SHOTS=<dir> node qa/v2-fake-controls-l38-f1.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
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
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};
// (The stub server's own synthetic run titles mention a lab project, so project names are not part of this list: the project picker is checked by role below.)
const SAMPLE = /\bSample\b|\bPreview\b|Scheduled routines|Suggested connectors|New channel|Choose project|Summarise this week|hosting renewal|Kitchen/i;

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function runViewport(browser, opts) {
  const tag = `${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  const ctx = await browser.newContext(opts);
  await ctx.addInitScript(() => { try { localStorage.setItem('noevia.v2.showUnfinished', 'true'); } catch { /* blocked */ } });
  const login = await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  check(login.status() === 200, `${tag}: signed in as the synthetic administrator`);
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  const posts = [];
  p.on('request', (r) => { if (r.method() === 'POST' && /\/api\/agents\/feed\/reply$/.test(r.url())) posts.push(r.postData()); });
  const notFound = [];
  p.on('response', (r) => { if (r.status() === 404 && /\/api\/agents\//.test(r.url())) notFound.push(r.url()); });

  // ── Agents with the unfinished switch on ──
  await p.goto(`${BASE}/ui-v2.html#/agents`);
  const box = p.locator('textarea#agent-home-draft');
  await box.waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForTimeout(600);
  const text = await p.locator('body').innerText();
  const hit = SAMPLE.exec(text);
  check(!hit, `${tag} Agents: no sample, preview, routine, connector, channel or project text${hit ? ` (found "${text.slice(Math.max(0, hit.index - 40), hit.index + 60).replace(/\s+/g, ' ')}")` : ''}`);
  check((await p.locator('textarea').count()) === 1, `${tag} Agents: one task composer, not two`);
  check((await p.getByRole('button', { name: /Choose project|Project/ }).count()) === 0, `${tag} Agents: no project picker`);
  check((await p.getByRole('tab', { name: /Remote browser|Browser/i }).count()) === 0, `${tag} Agents: no Remote browser tab while the server does not offer one`);
  await tap(p.locator('button[data-bare-plus]'));
  check((await p.locator('[data-bare-menu] [data-draft-approval]').first().textContent() || '').trim().length > 0, `${tag} Agents: the approval mode is shown in the + menu`);
  await p.keyboard.press('Escape');
  await p.locator('[data-bare-menu]').waitFor({ state: 'hidden', timeout: 5000 });
  await shot(p, `fix-f1-agents-${tag}`);

  // ── A task starts with no project ──
  await box.fill('Tidy the synthetic notes');
  await tap(p.locator('[data-draft-send]'));
  await p.locator('[data-draft-open-task]').first().waitFor({ state: 'visible', timeout: 10000 });
  const body = JSON.parse(posts[0] || '{}');
  check(posts.length === 1 && body.text === 'Tidy the synthetic notes' && body.approval === 'ask' && !('projectId' in body) && !('project' in body), `${tag} a task starts with no project and the approval mode is sent (${JSON.stringify(Object.keys(body))})`);
  await shot(p, `fix-f1-agents-started-${tag}`);

  // ── Chat home: real starters only; the Tools sheet (it replaced the + menu) has no inert entries ──
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(400);
  check(!/Sample|Preview/i.test(await p.locator('body').innerText()), `${tag} Chat home: no Sample or Preview badge`);
  await tap(p.locator('.composer button[data-control="tools"]').first());
  const sheet = p.locator('[data-tools-sheet]');
  await sheet.waitFor({ state: 'visible', timeout: 5000 });
  const items = sheet.locator('button, [role="switch"], [role="radio"]');
  await items.first().waitFor({ state: 'visible', timeout: 5000 });
  await p.waitForTimeout(600);
  const disabled = await items.evaluateAll((els) => els.filter((e) => e.disabled || e.getAttribute('aria-disabled') === 'true' || e.hasAttribute('data-disabled')).length);
  check(await items.count() > 0 && disabled === 0, `${tag} Chat home: the Tools sheet has no disabled entries (${disabled} of ${await items.count()})`);
  await shot(p, `fix-f1-chat-plus-${tag}`);
  await p.keyboard.press('Escape');

  check(errors.length === 0, `${tag}: no page errors${errors.length ? ` (${errors.join('; ')})` : ''}`);
  await ctx.close();
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], {
    env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_CODE: '1' },
    stdio: ['ignore', 'inherit', 'inherit'],
  });
  let browser;
  try {
    await waitUp();
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    await runViewport(browser, { viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
    await runViewport(browser, { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, colorScheme: 'light',
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1' });
  } catch (e) {
    fail(String(e && e.stack || e));
  } finally {
    if (browser) await browser.close();
    server.kill();
  }
  console.log(failed ? `${failed} FAILED` : 'ALL PASSED');
  process.exit(failed ? 1 : 0);
})();
