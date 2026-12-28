#!/usr/bin/env node
// A83 Piece A browser QA suite against the stand-in server:
// (6) Settings > Integrations > Nextcloud per-tool permissions
// (7) Project > Files > From storage single/multi text file copy (long, odd, RTL, duplicate, partial failure)
// (8) Folder pickers (Settings > Storage > Change folder & Project > Link folder) > New folder
// Checks 1280, 393, 320 px, dark/true-black/light themes, English & German, touch targets >= 44px on phone, zero sideways scroll.
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
const ROUND = process.env.QA_ROUND || 'r1';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let passed = 0;
let failed = 0;
const check = (ok, msg) => {
  if (ok) passed++;
  else failed++;
  console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`);
};

async function startStub(port, env = {}) {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, QA_CONNECT: 'drive', ...env },
    stdio: ['ignore', 'inherit', 'inherit'],
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`http://127.0.0.1:${port}/api/ready`)).status < 500) return server;
    } catch { /* not ready */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  server.kill();
  throw new Error('stub server did not start');
}

async function runScenario(browser, name, { viewport, isMobile = false, theme = 'dark', locale = 'en-GB', captureShots = false }) {
  const port = takePort();
  const server = await startStub(port);
  const base = `http://127.0.0.1:${port}`;
  const ctx = await browser.newContext({
    viewport,
    isMobile,
    hasTouch: isMobile,
    colorScheme: theme === 'light' ? 'light' : 'dark',
    reducedMotion: 'reduce',
    locale,
  });
  try {
    const signIn = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    if (signIn.status() !== 200) throw new Error('login failed');
    const a83 = (data) => ctx.request.post(`${base}/api/qa-a83`, { data });

    await ctx.addInitScript(({ th, loc }) => {
      try {
        localStorage.setItem('noevia.v2.theme', JSON.stringify(th));
        localStorage.setItem('noevia.v2.locale', loc);
      } catch { /* ignore */ }
    }, { th: theme, loc: locale });

    const p = await ctx.newPage();
    const errors = [];
    p.on('pageerror', (e) => errors.push(e.message));

    const checkLayout = async (step, selector) => {
      const m = await p.evaluate(({ sel, phone }) => {
        const pageOverflow = document.documentElement.scrollWidth - window.innerWidth;
        const root = sel ? document.querySelector(sel) : document.body;
        const smallTargets = [];
        if (phone && root) {
          for (const el of root.querySelectorAll('button, select, input[type="search"], input:not([type="hidden"])')) {
            const r = el.getBoundingClientRect();
            if (r.width === 0 || r.height === 0) continue;
            if (r.height < 43.5) smallTargets.push(`${el.tagName}:${(el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 24)}:${Math.round(r.height)}px`);
          }
        }
        let bg = '';
        if (document.documentElement.getAttribute('data-theme') === 'black' || document.documentElement.classList.contains('theme-black')) {
          bg = getComputedStyle(document.body).backgroundColor;
        }
        return { pageOverflow, smallTargets, bg };
      }, { sel: selector, phone: isMobile });
      check(m.pageOverflow <= 0, `${name} ${step}: no sideways scroll (overflow=${m.pageOverflow})`);
      if (isMobile) {
        check(m.smallTargets.length === 0, `${name} ${step}: touch targets >= 44px (${m.smallTargets.join(', ') || 'ok'})`);
      }
      if (SHOTS && captureShots) {
        fs.mkdirSync(SHOTS, { recursive: true });
        await p.screenshot({ path: path.join(SHOTS, `${ROUND}-${name}-${step}.png`) });
      }
    };

    // 1. Settings > Integrations: Nextcloud permissions + Storage folder picker New folder
    const settingsHash = isMobile ? '#/settings/accounts-ai#integrations' : '#/settings/integrations';
    await p.goto(`${base}/${settingsHash}`);
    const ncCard = p.locator('[data-connector="nextcloud"]');
    await ncCard.waitFor({ timeout: 20000 });
    await ncCard.scrollIntoViewIfNeeded();
    await p.waitForTimeout(300);

    // Expand Nextcloud tool permissions
    await ncCard.locator('button[aria-expanded]').click();
    await ncCard.locator('[role="radiogroup"]').first().waitFor({ timeout: 10000 });
    await ncCard.scrollIntoViewIfNeeded();
    await p.waitForTimeout(200);
    await checkLayout('1-nextcloud-perms', '[data-connector="nextcloud"]');

    // Change a read tool permission and verify server-returned value updates UI
    const firstGroup = ncCard.locator('[role="radiogroup"]').first();
    const blockRadio = firstGroup.locator('[role="radio"]').nth(2);
    await blockRadio.click();
    await p.waitForTimeout(250);
    check((await blockRadio.getAttribute('aria-checked')) === 'true', `${name}: Nextcloud read tool saved as Block`);

    // Verify server truth: when server overrides mode to 'ask', UI shows 'ask', not clicked 'allow'
    await a83({ ncPolicyOverride: 'ask' });
    const allowRadio = firstGroup.locator('[role="radio"]').nth(0);
    await allowRadio.click();
    await p.waitForTimeout(250);
    check((await firstGroup.locator('[role="radio"]').nth(1).getAttribute('aria-checked')) === 'true', `${name}: Nextcloud permission displays server-returned mode`);
    await a83({ ncPolicyOverride: null });

    // Open Storage > Change folder -> New folder
    const changeFolderBtn = p.locator('button[aria-expanded]').filter({ hasText: /Change folder|Ordner ändern/i }).first();
    await changeFolderBtn.scrollIntoViewIfNeeded();
    await changeFolderBtn.click();
    await p.locator('[data-storage-folder]').waitFor({ timeout: 10000 });
    await p.locator('[data-new-folder-open]').waitFor({ timeout: 10000 });
    await p.locator('[data-new-folder-open]').click();
    await p.locator('[data-new-folder-input]').fill('מחשבות 2027');
    await p.locator('[data-storage-folder]').scrollIntoViewIfNeeded();
    await p.waitForTimeout(150);
    await checkLayout('2-storage-new-folder', '[data-storage-folder]');
    await p.locator('[data-new-folder-submit]').click();
    await p.locator('[data-new-folder-status]').waitFor({ timeout: 10000 });
    await p.waitForTimeout(250);
    check((await p.locator('[data-storage-folder]').innerText()).includes('מחשבות 2027'), `${name}: new RTL folder appears in storage picker`);

    // 2. Project > Files: From storage copy (single/multi, duplicate, RTL, long, partial failure) + Link folder New folder
    await p.goto(`${base}/#/projects/proj-qa1`);
    await p.locator('[data-storage-file-pick]').waitFor({ timeout: 20000 });
    await p.locator('[data-storage-file-pick]').click();
    await p.locator('[data-storage-file-picker]').waitFor({ timeout: 10000 });
    await p.locator('[data-storage-copy-file="readme.md"]').waitFor({ timeout: 10000 });
    await p.waitForTimeout(200);

    // Select root readme.md + RTL + odd-chars + long filename
    await p.locator('[data-storage-copy-file="readme.md"]').click();
    await p.locator('[data-storage-copy-file="מחשבות_2026.md"]').click();
    const longFile = 'synthetic_very_long_quarterly_report_archive_2026_12_27_draft_review_notes_extra_segment_final_copy.md';
    await p.locator(`[data-storage-copy-file="${longFile}"]`).scrollIntoViewIfNeeded();
    await p.locator(`[data-storage-copy-file="${longFile}"]`).click();
    await checkLayout('3-storage-file-picker', '[data-storage-file-picker]');

    // Go into Notes, verify two-tier pre-copy long warnings (200k..800k maybe vs >800k truncated), select duplicate readme.md + truncated big-log.txt + broken.txt
    await p.locator('[data-storage-copy-dir="Notes"]').scrollIntoViewIfNeeded();
    await p.locator('[data-storage-copy-dir="Notes"]').click();
    await p.locator('[data-storage-copy-file="Notes/readme.md"]').waitFor({ timeout: 10000 });
    const medRow = p.locator('[data-storage-copy-file="Notes/medium-hebrew.txt"]');
    const medHint = await medRow.locator('[data-storage-copy-long="maybe"]').innerText();
    check(/May be too long to fit whole|Vielleicht zu lang, um ganz zu passen/i.test(medHint), `${name}: medium-hebrew.txt (350 kB) shows uncertain hint (${medHint})`);
    const bigLogRow = p.locator('[data-storage-copy-file="Notes/big-log.txt"]');
    const bigLogLong = await bigLogRow.locator('[data-storage-copy-long="truncated"]').innerText();
    check(/Only the first part fits|Nur der erste Teil passt/i.test(bigLogLong), `${name}: big-log.txt (>800 kB) warns before copying (${bigLogLong})`);
    await p.locator('[data-storage-copy-file="Notes/readme.md"]').click();
    await bigLogRow.click();
    await p.locator('[data-storage-copy-file="Notes/broken.txt"]').click();
    await p.locator('[data-storage-copy-submit]').click();
    await p.locator('[data-storage-copy-result]').waitFor({ timeout: 15000 });
    await p.locator('[data-storage-copy-result]').scrollIntoViewIfNeeded();
    await p.waitForTimeout(250);
    await checkLayout('4-storage-copy-result', '[data-storage-file-picker]');

    const inText = await p.locator('[data-storage-copy-in]').innerText();
    const failText = await p.locator('[data-storage-copy-failed]').innerText();
    const expectedFirstPart = locale.startsWith('de') ? 'big-log (erster Teil).txt' : 'big-log (first part).txt';
    check(inText.includes('readme (2).md') && inText.includes('מחשבות_2026.md') && inText.includes(expectedFirstPart) && inText.includes('synthetic_very_long_quarterly_report'), `${name}: copied list names all 5 files including duplicate, RTL, long & first-part name (${expectedFirstPart})`);
    check(failText.includes('broken.txt') && !failText.includes('storage returned') && !failText.includes('WebDAV returned'), `${name}: failed list names broken.txt with plain sentence`);
    const closeLabel = (await p.locator('[data-storage-copy-close]').innerText()).trim();
    const retryLabel = (await p.locator('[data-storage-copy-submit]').innerText()).trim();
    check(/^(Done|Fertig)$/i.test(closeLabel), `${name}: close button reads Done after partial copy (${closeLabel})`);
    check(/^(Try again|Erneut versuchen|Nochmal versuchen)$/i.test(retryLabel), `${name}: primary button reads Try again for ticked failed file (${retryLabel})`);

    // Close picker via Done button and confirm the project's Files list keeps the "(first part)" name
    await p.locator('[data-storage-copy-close]').click();
    await p.waitForTimeout(250);
    const projectFilesText = await p.locator('ul[aria-label]').filter({ hasText: expectedFirstPart }).first().innerText();
    check(projectFilesText.includes(expectedFirstPart), `${name}: project Files list persistently shows ${expectedFirstPart}`);

    // Open Link folder picker -> create new folder
    await p.locator('[data-linked-folder-add]').click();
    await p.locator('[data-new-folder-open]').waitFor({ timeout: 10000 });
    await p.locator('[data-new-folder-open]').click();
    await p.locator('[data-new-folder-input]').fill('Sprint Notes');
    await p.locator('[data-new-folder-submit]').click();
    await p.locator('[data-browse-link="Sprint Notes"]').waitFor({ timeout: 10000 });
    await p.waitForTimeout(200);
    await checkLayout('5-project-link-new-folder', '[data-slot="dialog-content"]');

    check(errors.length === 0, `${name}: zero uncaught page errors (${errors.join('; ') || 'none'})`);
  } finally {
    await ctx.close();
    server.kill();
  }
}

(async () => {
  const launchOpts = process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {};
  const browser = await chromium.launch({ headless: true, ...launchOpts });
  try {
    await runScenario(browser, '1280-black-en', { viewport: { width: 1280, height: 860 }, theme: 'black', locale: 'en-GB', captureShots: true });
    await runScenario(browser, '1280-light-en', { viewport: { width: 1280, height: 860 }, theme: 'light', locale: 'en-GB', captureShots: true });
    await runScenario(browser, '393-dark-en', { viewport: { width: 393, height: 852 }, isMobile: true, theme: 'dark', locale: 'en-GB', captureShots: true });
    await runScenario(browser, '320-dark-de', { viewport: { width: 320, height: 740 }, isMobile: true, theme: 'dark', locale: 'de-DE', captureShots: true });
  } finally {
    await browser.close();
  }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`);
  process.exit(failed > 0 ? 1 : 0);
})();
