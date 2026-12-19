// Small Playwright verification & screenshot capture for Settings > Constitution.
// Runs against a local Vite dev server with synthetic API responses only (no backend required).
// Usage: node tests/workflow/constitution-playwright.mjs <round-label> [out-dir]
import { createRequire } from 'node:module';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { spawn } from 'node:child_process';

const require = createRequire(import.meta.url);
const pwPath = process.env.PLAYWRIGHT_CORE_PATH || 'playwright-core';
const { chromium } = require(pwPath);

const round = process.argv[2] || 'r1';
const outDir = resolve(process.argv[3] || `../reports/constitution-ui/${round}`);
mkdirSync(outDir, { recursive: true });

const PORT = Number(process.env.QA_PORT || 5187);
const BASE_URL = `http://127.0.0.1:${PORT}`;
const NOW = Date.UTC(2026, 11, 19, 18, 0, 0);

const INITIAL_V1 = [
  '# Core Constitution',
  '',
  '## 1. Privacy & Boundaries',
  '- Keep private records sealed and local-only unless explicitly authorized.',
  '- Never expose credentials, tokens, or secrets in outputs or logs.',
  '',
  '## 2. Honesty',
  '- State uncertainty plainly and cite exact evidence for claims.',
].join('\n');

const INITIAL_V2 = [
  '# Core Constitution',
  '',
  '## 1. Privacy & Boundaries',
  '- Keep private records sealed and local-only unless explicitly authorized.',
  '- Never expose credentials, tokens, or secrets in outputs or logs.',
  '',
  '## 2. Honesty & Verification',
  '- State uncertainty plainly and cite exact evidence for claims.',
  '- Never report an unverified action as complete.',
  '',
  '## 3. Respect User Priority',
  '- Yield background tasks whenever an interactive user request is waiting.',
].join('\n');

function createSyntheticStore() {
  return {
    activeSeq: 2,
    versions: [
      {
        seq: 1,
        sha256: '4a7f2c9e18b3d051a88e9c1b2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e',
        content: INITIAL_V1,
        authorId: 'u_owner_synth',
        createdAt: NOW - 86_400_000 * 3,
        summary: 'Initial baseline governance rules',
      },
      {
        seq: 2,
        sha256: '8f3b61d2e4c7901234567890abcdef1234567890abcdef1234567890abcdef12',
        content: INITIAL_V2,
        authorId: 'u_owner_synth',
        createdAt: NOW - 3_600_000 * 2,
        summary: 'Add verification integrity and user-priority yield rule',
      },
    ],
    events: [
      { kind: 'rollback', seq: 1, by: 'u_owner_synth', at: NOW - 86_400_000 },
    ],
    instructions: {
      text: 'Prefer concise, structured summaries with exact file links and verification steps.',
      style: 'concise',
      advanced: { warmth: 'auto', enthusiasm: 'auto', headers: 'auto', emoji: 'off' },
      language: 'British English',
      maxChars: 4000,
      updatedAt: NOW - 7_200_000,
    },
    adminHitsByMember: [],
  };
}

async function startVite() {
  const proc = spawn(
    process.execPath,
    ['node_modules/vite/bin/vite.js', '--configLoader', 'runner', '--config', 'vite.v2.config.ts', '--host', '127.0.0.1', '--port', String(PORT), '--strictPort'],
    { cwd: resolve('.'), stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let ready = false;
  await new Promise((res, rej) => {
    const timer = setTimeout(() => rej(new Error('Vite dev server timed out')), 30_000);
    const onData = (buf) => {
      if (String(buf).includes(`:${PORT}`)) {
        ready = true;
        clearTimeout(timer);
        res();
      }
    };
    proc.stdout.on('data', onData);
    proc.stderr.on('data', onData);
    proc.on('exit', (code) => {
      if (!ready) {
        clearTimeout(timer);
        rej(new Error(`Vite exited early with code ${code}`));
      }
    });
  });
  return proc;
}

async function stubRoutes(page, role, store, mode = 'ok') {
  await page.route('**/version.json*', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ version: 'dev' }) }));
  await page.route('**/favicon.ico', (r) => r.fulfill({ status: 204 }));
  await page.route('**/api/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const method = req.method().toUpperCase();
    const sendJson = (body, status = 200) =>
      route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });

    if (path === '/api/auth/session') {
      return sendJson({
        authenticated: true,
        setupRequired: false,
        user: {
          id: role === 'admin' ? 'u_owner_synth' : 'u_member_synth',
          username: role === 'admin' ? 'owner' : 'reader',
          displayName: role === 'admin' ? 'Workspace Owner' : 'Team Member',
          role,
          diaryEnabled: false,
        },
      });
    }
    if (path === '/api/features') return sendJson({ flags: {} });
    if (path === '/api/account/preferences') {
      return sendJson({
        notifications: { replyFinished: true, approvalNeeded: true },
        sendKey: 'enter',
        locale: 'en-GB',
        tools: { personal: [], off: [] },
      });
    }
    if (path === '/api/profile') {
      return sendJson({
        id: role === 'admin' ? 'u_owner_synth' : 'u_member_synth',
        username: role === 'admin' ? 'owner' : 'reader',
        displayName: role === 'admin' ? 'Workspace Owner' : 'Team Member',
        role,
      });
    }
    if (path === '/api/constitution' && method === 'GET') {
      if (mode === 'hash-mismatch') {
        return sendJson({ error: 'constitution integrity mismatch', code: 'HASH_MISMATCH' }, 500);
      }
      if (mode === 'load-error') {
        return sendJson({ error: 'constitution storage unavailable' }, 503);
      }
      const entry = store.versions.find((v) => v.seq === store.activeSeq) || null;
      return sendJson({ active: entry ? { ...entry } : null, readOnly: role !== 'admin' });
    }
    if (path.startsWith('/api/admin/constitution')) {
      if (role !== 'admin') {
        store.adminHitsByMember.push(`${method} ${path}`);
        return sendJson({ error: 'Administrator access required.' }, 403);
      }
      if (path === '/api/admin/constitution/history' && method === 'GET') {
        return sendJson({
          activeSeq: store.activeSeq,
          versions: store.versions.map((v) => ({
            seq: v.seq,
            sha256: v.sha256,
            authorId: v.authorId,
            createdAt: v.createdAt,
            summary: v.summary,
            active: v.seq === store.activeSeq,
          })),
          events: store.events,
        });
      }
      const m = path.match(/^\/api\/admin\/constitution\/versions\/(\d+)$/);
      if (m && method === 'GET') {
        const entry = store.versions.find((v) => v.seq === Number(m[1]));
        if (!entry) return sendJson({ error: 'constitution version not found' }, 404);
        return sendJson({ ...entry, active: entry.seq === store.activeSeq });
      }
      if (path === '/api/admin/constitution' && method === 'PUT') {
        const body = req.postDataJSON() || {};
        const seq = Math.max(...store.versions.map((v) => v.seq)) + 1;
        const next = {
          seq,
          sha256: 'c0ffee0123456789abcdef0123456789abcdef0123456789abcdef0123456789',
          content: String(body.content || ''),
          authorId: 'u_owner_synth',
          createdAt: NOW,
          summary: String(body.summary || '').trim(),
        };
        store.versions.push(next);
        store.activeSeq = seq;
        return sendJson({ seq: next.seq, sha256: next.sha256, createdAt: next.createdAt, summary: next.summary });
      }
      if (path === '/api/admin/constitution/rollback' && method === 'POST') {
        const body = req.postDataJSON() || {};
        const entry = store.versions.find((v) => v.seq === Number(body.seq));
        if (!entry) return sendJson({ error: 'constitution version not found' }, 404);
        store.activeSeq = entry.seq;
        store.events.push({ kind: 'rollback', seq: entry.seq, by: 'u_owner_synth', at: NOW });
        return sendJson({ seq: entry.seq, sha256: entry.sha256, rolledBack: true });
      }
    }
    if (path === '/api/account/instructions') {
      if (method === 'PUT') {
        const body = req.postDataJSON() || {};
        store.instructions = {
          ...store.instructions,
          text: String(body.text || '').trim(),
          language: String(body.language || '').trim(),
          updatedAt: NOW,
        };
      }
      return sendJson(store.instructions);
    }
    // Safe empty stubs for unrelated background shell reads.
    if (path === '/api/chats' || path === '/api/projects') return sendJson([]);
    if (path === '/api/models') return sendJson({ models: [] });
    return sendJson({});
  });
}

async function assertNoHorizontalOverflow(page, label) {
  const result = await page.evaluate(() => {
    const doc = document.documentElement;
    const scroller = document.querySelector('[data-constitution-pane]')?.closest('[data-slot="scroll-area-viewport"]');
    return {
      docOverflow: doc.scrollWidth - doc.clientWidth,
      paneOverflow: scroller ? scroller.scrollWidth - scroller.clientWidth : 0,
    };
  });
  if (result.docOverflow > 1 || result.paneOverflow > 1) {
    throw new Error(`${label}: horizontal overflow detected: ${JSON.stringify(result)}`);
  }
}

async function captureClippedScroll(page, file, fullPane = true) {
  if (!fullPane) {
    await page.screenshot({ path: file });
    return;
  }
  await page.screenshot({ path: file, fullPage: true });
}

async function main() {
  const vite = await startVite();
  let browser;
  try {
    const executablePath = process.env.PLAYWRIGHT_CHROMIUM_PATH || undefined;
    browser = await chromium.launch({ headless: true, executablePath });

    const errors = [];
    const store = createSyntheticStore();

    // 1. Desktop 1440px — Admin view (default + diff + save confirm + inspect v1)
    {
      const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
      const page = await ctx.newPage();
      page.on('pageerror', (e) => errors.push(`admin-1440 pageerror: ${e.message}`));
      page.on('response', (r) => { if (r.status() >= 400) console.log('HTTP', r.status(), r.url()); });
      page.on('console', (m) => { if (m.type() === 'error') errors.push(`admin-1440 console: ${m.text()} (${m.location().url})`); });
      await ctx.addCookies([{ name: 'noevia_csrf', value: 'synth-pw-csrf', url: BASE_URL }]);
      await stubRoutes(page, 'admin', store);

      await page.goto(`${BASE_URL}/ui-v2.html#/settings/constitution`, { waitUntil: 'networkidle' });
      await page.locator('[data-constitution-editor]').waitFor({ timeout: 15_000 });
      await page.locator('[data-constitution-history] [data-constitution-version="1"]').waitFor({ timeout: 10_000 });
      await assertNoHorizontalOverflow(page, 'admin-1440');

      // Capture top of dialog
      await captureClippedScroll(page, `${outDir}/admin-1440.png`, false);

      // Scroll inside Settings dialog viewport to capture history + Tier 2 too
      await page.evaluate(() => {
        const scroller = document.querySelector('[data-constitution-pane]')?.closest('[data-slot="scroll-area-viewport"]')
          || document.querySelector('[data-settings-page]');
        if (scroller) scroller.scrollTop = scroller.scrollHeight;
      });
      await page.waitForTimeout(200);
      await captureClippedScroll(page, `${outDir}/admin-1440-lower.png`, false);

      // Test edit -> diff preview -> confirm save -> banner
      await page.evaluate(() => {
        const scroller = document.querySelector('[data-constitution-pane]')?.closest('[data-slot="scroll-area-viewport"]');
        if (scroller) scroller.scrollTop = 0;
      });
      await page.locator('[data-constitution-editor]').fill(`${INITIAL_V2}\n- Keep every edit auditable with a concise summary.`);
      await page.locator('[data-constitution-summary]').fill('Add audit summary guideline');
      await page.locator('[data-constitution-tab="diff"]').click();
      await page.locator('[data-constitution-diff]').waitFor({ timeout: 5_000 });
      await captureClippedScroll(page, `${outDir}/admin-1440-diff.png`, false);

      await page.locator('[data-constitution-save]').click();
      await page.locator('[data-constitution-save-dialog]').waitFor({ timeout: 5_000 });
      await page.locator('[data-constitution-confirm-save]').click();
      await page.locator('[data-constitution-notice]').waitFor({ timeout: 5_000 });
      const noticeText = await page.locator('[data-constitution-notice]').innerText();
      if (!noticeText.includes('v3')) throw new Error(`Expected v3 notice, got: ${noticeText}`);
      await page.evaluate(() => {
        const scroller = document.querySelector('[data-constitution-pane]')?.closest('[data-slot="scroll-area-viewport"]');
        if (scroller) scroller.scrollTop = 0;
      });
      await page.waitForTimeout(150);
      await captureClippedScroll(page, `${outDir}/admin-1440-saved.png`, false);

      // Inspect v1 snapshot
      await page.locator('[data-constitution-inspect="1"]').scrollIntoViewIfNeeded();
      await page.locator('[data-constitution-inspect="1"]').click();
      await page.locator('[data-constitution-version-panel="1"] pre').waitFor({ timeout: 5_000 });
      await page.locator('[data-constitution-version-panel="1"]').scrollIntoViewIfNeeded();
      await page.waitForTimeout(150);
      await captureClippedScroll(page, `${outDir}/admin-1440-inspect.png`, false);

      await ctx.close();
    }

    // 2. Desktop 1440px — Member read-only view
    {
      const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
      const page = await ctx.newPage();
      page.on('pageerror', (e) => errors.push(`member-1440 pageerror: ${e.message}`));
      page.on('console', (m) => { if (m.type() === 'error') errors.push(`member-1440 console: ${m.text()}`); });
      await stubRoutes(page, 'member', store);

      await page.goto(`${BASE_URL}/ui-v2.html#/settings/constitution`, { waitUntil: 'networkidle' });
      await page.locator('[data-constitution-readonly-text]').waitFor({ timeout: 15_000 });
      if (await page.locator('[data-constitution-editor]').count()) throw new Error('Member must not see Tier 1 editor');
      if (await page.locator('[data-constitution-history]').count()) throw new Error('Member must not see admin history');
      if (store.adminHitsByMember.length > 0) throw new Error(`Member hit admin routes: ${store.adminHitsByMember.join(', ')}`);
      await assertNoHorizontalOverflow(page, 'member-1440');
      await captureClippedScroll(page, `${outDir}/member-1440.png`, false);
      await ctx.close();
    }

    // 3. Mobile 390px — Admin view (full page)
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: 'dark', isMobile: true });
      const page = await ctx.newPage();
      page.on('pageerror', (e) => errors.push(`admin-390 pageerror: ${e.message}`));
      page.on('console', (m) => { if (m.type() === 'error') errors.push(`admin-390 console: ${m.text()}`); });
      await stubRoutes(page, 'admin', store);

      await page.goto(`${BASE_URL}/ui-v2.html#/settings/constitution`, { waitUntil: 'networkidle' });
      await page.locator('[data-constitution-editor]').waitFor({ timeout: 15_000 });
      await page.waitForTimeout(250);
      await assertNoHorizontalOverflow(page, 'admin-390');
      await captureClippedScroll(page, `${outDir}/admin-390.png`, false);
      await page.evaluate(() => { const el = document.querySelector('[data-constitution-history]'); if (el) el.scrollIntoView({ behavior: 'instant', block: 'start' }); });
      await page.waitForTimeout(150);
      await captureClippedScroll(page, `${outDir}/admin-390-lower.png`, false);
      await ctx.close();
    }

    // 4. Mobile 390px — Member read-only view (full page)
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: 'dark', isMobile: true });
      const page = await ctx.newPage();
      page.on('pageerror', (e) => errors.push(`member-390 pageerror: ${e.message}`));
      page.on('console', (m) => { if (m.type() === 'error') errors.push(`member-390 console: ${m.text()}`); });
      await stubRoutes(page, 'member', store);

      await page.goto(`${BASE_URL}/ui-v2.html#/settings/constitution`, { waitUntil: 'networkidle' });
      await page.locator('[data-constitution-readonly-text]').waitFor({ timeout: 15_000 });
      await page.waitForTimeout(250);
      await assertNoHorizontalOverflow(page, 'member-390');
      await captureClippedScroll(page, `${outDir}/member-390.png`, false);
      await ctx.close();
    }

    // 5 & 6. Fail-closed error states (HASH_MISMATCH and 503 load failure) at 1440px & 390px
    for (const errCase of [
      { mode: 'hash-mismatch', label: 'hash-mismatch', vp: { width: 1440, height: 900 }, isMobile: false },
      { mode: 'hash-mismatch', label: 'hash-mismatch', vp: { width: 390, height: 844 }, isMobile: true },
      { mode: 'load-error', label: 'load-error', vp: { width: 1440, height: 900 }, isMobile: false },
      { mode: 'load-error', label: 'load-error', vp: { width: 390, height: 844 }, isMobile: true },
    ]) {
      const ctx = await browser.newContext({ viewport: errCase.vp, colorScheme: 'dark', isMobile: errCase.isMobile });
      const page = await ctx.newPage();
      page.on('pageerror', (e) => errors.push(`${errCase.label}-${errCase.vp.width} pageerror: ${e.message}`));
      page.on('console', (m) => {
        if (m.type() === 'error' && !m.text().includes('Failed to load resource')) {
          errors.push(`${errCase.label}-${errCase.vp.width} console: ${m.text()}`);
        }
      });
      await stubRoutes(page, 'admin', store, errCase.mode);
      await page.goto(`${BASE_URL}/ui-v2.html#/settings/constitution`, { waitUntil: 'networkidle' });
      await page.locator('[data-constitution-error]').waitFor({ timeout: 15_000 });
      if (await page.locator('[data-constitution-editor]').count()) throw new Error(`${errCase.label}: editor must be blocked`);
      if (await page.locator('[data-constitution-tier1]').count()) throw new Error(`${errCase.label}: Tier 1 panel must be hidden`);
      if (await page.locator('[data-constitution-history]').count()) throw new Error(`${errCase.label}: history card must be hidden`);
      await assertNoHorizontalOverflow(page, `${errCase.label}-${errCase.vp.width}`);
      await captureClippedScroll(page, `${outDir}/${errCase.label}-${errCase.vp.width}.png`, false);
      await ctx.close();
    }

    if (errors.length > 0) {
      throw new Error(`Console/page errors:\n${errors.join('\n')}`);
    }
    console.log(`PASS constitution-playwright (${round}): 8 contexts checked, 0 errors, screenshots saved to ${outDir}`);
  } finally {
    await browser?.close();
    vite.kill('SIGTERM');
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
