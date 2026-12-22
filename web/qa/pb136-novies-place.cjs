#!/usr/bin/env node
// Playwright browser QA & multi-viewport screenshot capture for PB136 "Novie's Place"
// and the 24h Diary-read lock note in Settings > Service tokens.
//
// Asserts:
// - Zero external network requests (every request URL matches same origin).
// - Zero pageerror / console errors across all 5 viewports (1280x720, 1440x900, 390x844, 568x320, 820x1180).
// - Zero horizontal overflow across all 5 viewports.
// - Header tabs never overlap centered mode switch on desktop/tablet (en-GB, de-DE, fr-FR, es-ES, nl-NL).
// - Phone More sheet tile >= 44x44px tap target and contains Novie's Place.
// - Direct /app/novies-place/ response carries sandbox CSP header.
// - A one-part page has no "Show more"; a long one shows it, lands on the new part, keeps its place, ends, and a new page starts over.
// - Covered text is not in the page or in any request until the owner taps, and is covered again on a new page.
// - Captures ok, long, covered, stale, missing, invalid, and Settings > Service tokens across light and dark themes.
'use strict';

const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { spawn } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_OUT || path.join(ROOT, '..', 'reports', 'pb136-novies-place', 'round-1'));
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core');

const VIEWPORTS = [
  { name: '1280x720', viewport: { width: 1280, height: 720 }, isMobile: false, hasTouch: false },
  { name: '1440x900', viewport: { width: 1440, height: 900 }, isMobile: false, hasTouch: false },
  { name: '390x844', viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true },
  { name: '568x320', viewport: { width: 568, height: 320 }, isMobile: true, hasTouch: true },
  { name: '820x1180', viewport: { width: 820, height: 1180 }, isMobile: false, hasTouch: true },
];

const STRESS_LOCALES = ['de-DE', 'fr-FR', 'es-ES', 'nl-NL'];

const freePort = () => new Promise((res, rej) => {
  const s = net.createServer();
  s.once('error', rej);
  s.listen(0, '127.0.0.1', () => {
    const { port } = s.address();
    s.close(() => res(port));
  });
});

async function startStub(env) {
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], {
    env: { ...process.env, QA_DIST: DIST, ...env },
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

async function setState(base, payload) {
  const r = await fetch(`${base}/api/qa-novies-place`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  });
  if (!r.ok) throw new Error(`setState failed: ${r.status}`);
}

async function setLocale(base, locale) {
  await fetch(`${base}/api/account/preferences`, {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ locale }),
  });
}

async function signIn(page) {
  await page.locator('[data-snapshot-state], [data-workspace-bar], textarea, input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ state: 'visible', timeout: 30000 });
  if (await page.locator('[data-snapshot-state], [data-workspace-bar], textarea').count()) return;
  const use = page.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await page.locator('input[autocomplete^="username"]').fill('qa-v2');
  await page.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await page.locator('button[type=submit]').click();
  await page.waitForTimeout(1200);
  const later = page.getByRole('button', { name: 'Set up later' });
  if (await later.count()) {
    await later.click();
    await page.waitForTimeout(800);
  }
}

const ONE_PART = { parts: 1, covered: 0, hiddenBytes: 0, stylesDropped: 0 };

/** The frame's text and scroll position. The frame is sandboxed, but the browser driver can still look inside. */
async function frameView(page) {
  const handle = await page.waitForSelector('[data-workspace-frame="novies-place"]');
  const frame = await handle.contentFrame();
  await frame.waitForLoadState('load');
  return { url: frame.url(), sandbox: await handle.getAttribute('sandbox'), text: await frame.evaluate(() => document.body.innerText), frame };
}

async function checkLongPage(page, base, vp, scheme, check) {
  const at = `${vp.name}/${scheme} long page`;
  const open = async (payload) => {
    await setState(base, payload);
    await page.goto(`${base}/#/chat`);
    await page.waitForTimeout(120);
    await page.goto(`${base}/#/workspace/novies-place`);
    await page.waitForSelector('[data-novies-place-more]', { timeout: 15000 });
  };
  const shoot = (name) => page.screenshot({ path: path.join(OUT, `${vp.name}-${scheme}-${name}.png`), fullPage: false });
  const showRequests = [];
  const watch = (r) => { if (r.url().includes('show=')) showRequests.push(r.url()); };
  page.on('request', watch);
  await open({ state: 'ok', snapshot: 'qa00000000000002', parts: 3, covered: 1, hiddenBytes: 2500, stylesDropped: 1 });
  await page.waitForTimeout(250);
  let v = await frameView(page);
  check(v.text.includes('Part 1, line 40') && !v.text.includes('Part 2'), `${at}: opens with the first part only`);
  check(v.text.includes('covered') && !v.text.includes('synthetic-key-0001') && showRequests.length === 0, `${at}: covered text is not sent before the tap`);
  const more = page.locator('[data-novies-place-more]');
  const box = await more.boundingBox();
  const inView = !!box && box.y >= 0 && box.y + box.height <= vp.viewport.height && box.x >= 0 && box.x + box.width <= vp.viewport.width;
  check(inView && (!vp.isMobile || (box.height >= 44 && box.width >= 44)), `${at}: "Show more" is on screen and big enough`, box);
  const bar = await page.evaluate(() => {
    const h = (q) => document.querySelector(q)?.getBoundingClientRect().height ?? 0;
    return { frame: h('[data-workspace-frame]'), over: document.documentElement.scrollWidth - document.documentElement.clientWidth };
  });
  check(bar.over <= 1 && bar.frame >= vp.viewport.height * 0.4, `${at}: no overflow, and the page keeps its room`, bar);
  await shoot('long');
  const history = await page.evaluate(() => window.history.length);
  await more.click();
  await page.waitForTimeout(350);
  v = await frameView(page);
  const top = await v.frame.evaluate(() => document.getElementById('part-2')?.getBoundingClientRect().top ?? null);
  check(v.url.endsWith('?parts=2#part-2') && v.sandbox === '' && v.text.includes('Part 1, line 1') && v.text.includes('Part 2, line 40'), `${at}: one press adds the next part`, { url: v.url });
  check(top !== null && Math.abs(top) <= 40, `${at}: lands on the new part`, { top });
  check((await page.evaluate(() => window.history.length)) === history, `${at}: the Back button gets no extra step`);
  await page.locator('[data-novies-place-covered]').click();
  await page.waitForTimeout(350);
  v = await frameView(page);
  check(v.text.includes('synthetic-key-0001') && v.text.includes('Part 2') && !v.text.includes('Part 3'), `${at}: the tap shows the covered text and keeps the parts`);
  await shoot('long-shown');
  await more.click();
  await page.waitForTimeout(350);
  check((await more.count()) === 0 && (await page.locator('[data-novies-place-parts]').innerText()).includes('All 3 parts'), `${at}: the button goes away at the end`);
  await setState(base, { snapshot: 'qa00000000000003' });
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await page.waitForSelector('[data-novies-place-more]', { timeout: 15000 });
  await page.waitForTimeout(350);
  v = await frameView(page);
  check(!v.text.includes('Part 2') && !v.text.includes('synthetic-key-0001'), `${at}: a new page starts at part 1 and covered`);
  page.off('request', watch);
  await open({ snapshot: 'qa00000000000004', caption: `${'Low mist cleared before noon and left a pale shell near the bend. '.repeat(8)}` });
  const cap = page.locator('[data-novies-place-caption-toggle]');
  await cap.click();
  await page.waitForTimeout(200);
  check((await cap.getAttribute('aria-expanded')) === 'true', `${at}: a long caption opens`);
  await shoot('caption-open');
  await setState(base, { ...ONE_PART, snapshot: 'qa00000000000001', caption: 'Morning walk - clear tide, smooth stones by the jetty' });
}

async function checkHeaderNoCollision(page) {
  return page.evaluate(() => {
    const bar = document.querySelector('.mode-header');
    if (!bar) return { ok: true, skipped: true };
    const nav = bar.querySelector('nav:not(.mode-switch)');
    const sw = bar.querySelector('.mode-switch');
    const right = bar.querySelector('[data-workspace-right]');
    if (!nav || !sw) return { ok: true, skipped: true };
    const nr = nav.getBoundingClientRect();
    const sr = sw.getBoundingClientRect();
    const overlapLeft = !(nr.right <= sr.left + 1 || nr.left >= sr.right - 1 || nr.bottom <= sr.top + 1 || nr.top >= sr.bottom - 1);
    let overlapRight = false;
    if (right) {
      const rr = right.getBoundingClientRect();
      overlapRight = !(sr.right <= rr.left + 1 || sr.left >= rr.right - 1 || sr.bottom <= rr.top + 1 || sr.top >= rr.bottom - 1);
    }
    // Also ensure tab labels are not clipped outside the header box horizontally.
    const br = bar.getBoundingClientRect();
    const navOutOfBounds = nr.right > br.right + 1 || nr.left < br.left - 1;
    const swOutOfBounds = sr.right > br.right + 1 || sr.left < br.left - 1;
    return {
      ok: !overlapLeft && !overlapRight && !navOutOfBounds && !swOutOfBounds,
      overlapLeft,
      overlapRight,
      navOutOfBounds,
      swOutOfBounds,
      barW: Math.round(br.width),
      navRect: { l: Math.round(nr.left), r: Math.round(nr.right), t: Math.round(nr.top), b: Math.round(nr.bottom) },
      swRect: { l: Math.round(sr.left), r: Math.round(sr.right), t: Math.round(sr.top), b: Math.round(sr.bottom) },
      rightRect: right ? { l: Math.round(right.getBoundingClientRect().left), r: Math.round(right.getBoundingClientRect().right), t: Math.round(right.getBoundingClientRect().top), b: Math.round(right.getBoundingClientRect().bottom) } : null,
    };
  });
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html')) && !fs.existsSync(path.join(DIST, 'index.html'))) {
    console.error(`FAIL: ${DIST} not built`);
    process.exit(1);
  }
  fs.mkdirSync(OUT, { recursive: true });
  const results = [];
  let failed = 0;
  const check = (ok, msg, detail) => {
    if (!ok) failed++;
    results.push({ ok, msg, detail });
    console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}${detail ? ' ' + JSON.stringify(detail) : ''}`);
  };

  const { child, base } = await startStub({
    QA_WORKSPACES: 'hermes,novies-place',
    QA_AGENTS: '1',
    QA_DIARY: '1',
    QA_VERSION: 'pb136-qa',
    QA_LIBRARY: 'on',
    QA_NOVIES_PLACE_STATE: 'ok',
  });
  let browser;
  try {
    browser = await chromium.launch({
      executablePath: process.env.QA_CHROME_PATH,
      args: ['--no-sandbox', '--disable-dev-shm-usage'],
    });

    // Direct /app/novies-place/ response carries sandbox CSP header.
    const directRes = await fetch(`${base}/app/novies-place/`);
    const directCsp = directRes.headers.get('content-security-policy') || '';
    check(directCsp.includes('sandbox;'), 'direct /app/novies-place/ CSP includes sandbox;', { directCsp });

    const externalRequests = [];
    const consoleErrors = [];
    const pageErrors = [];

    for (const vp of VIEWPORTS) {
      for (const scheme of ['light', 'dark']) {
        await setLocale(base, 'en-GB');
        const ctx = await browser.newContext({
          viewport: vp.viewport,
          isMobile: vp.isMobile,
          hasTouch: vp.hasTouch,
          colorScheme: scheme,
          locale: 'en-GB',
        });
        const page = await ctx.newPage();
        page.on('pageerror', (e) => pageErrors.push(`${vp.name}/${scheme}: ${e.message}`));
        const badResponses = [];
        page.on('response', (r) => {
          if (r.status() >= 400) badResponses.push(`${r.status()} ${new URL(r.url()).pathname}`);
        });
        page.on('console', (m) => {
          if (m.type() === 'error') consoleErrors.push(`${vp.name}/${scheme}: ${m.text()} [last=${badResponses[badResponses.length - 1] || 'none'}]`);
        });
        page.on('request', (r) => {
          const u = r.url();
          if (!u.startsWith(base) && !u.startsWith('data:') && !u.startsWith('about:') && !u.startsWith('blob:')) {
            externalRequests.push(`${vp.name}/${scheme}: ${u}`);
          }
        });

        await setState(base, {
          state: 'ok',
          caption: 'Morning walk - clear tide, smooth stones by the jetty',
          ageSeconds: 7200,
        });
        await page.goto(`${base}/#/workspace/novies-place`);
        await page.waitForTimeout(500);
        await signIn(page);
        if (!page.url().includes('#/workspace/novies-place')) {
          await page.goto(`${base}/#/workspace/novies-place`);
        }
        await page.waitForSelector('[data-snapshot-state="ok"]', { timeout: 15000 });
        await page.waitForTimeout(450);

        const ov = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        check(ov <= 1, `${vp.name}/${scheme} ok: no horizontal overflow`, { ov });

        if (!vp.isMobile) {
          const col = await checkHeaderNoCollision(page);
          check(col.ok, `${vp.name}/${scheme} ok: header tabs do not collide with mode switch`, col);
          const tabIds = await page.locator('[data-workspace]').evaluateAll((els) => els.map((e) => e.getAttribute('data-workspace')));
          check(tabIds.includes('novies-place') && !tabIds.includes('n8n'), `${vp.name}/${scheme} shows novies-place and not n8n`, { tabIds });
          const newTabLink = page.locator('[data-workspace-new-tab]');
          check((await newTabLink.count()) === 1 && (await newTabLink.getAttribute('href')) === '#/workspace/novies-place', `${vp.name}/${scheme} Open in a new tab opens the Noevia page`);
        }

        const iframeAttrs = await page.locator('[data-workspace-frame="novies-place"]').evaluate((el) => ({
          sandbox: el.getAttribute('sandbox'),
          referrerPolicy: el.getAttribute('referrerpolicy'),
        }));
        check(iframeAttrs.sandbox === '' && iframeAttrs.referrerPolicy === 'no-referrer', `${vp.name}/${scheme} iframe strictly sandboxed`, iframeAttrs);

        await page.screenshot({ path: path.join(OUT, `${vp.name}-${scheme}-ok.png`), fullPage: false });

        check((await page.locator('[data-novies-place-parts], [data-novies-place-notes]').count()) === 0, `${vp.name}/${scheme} one-part page has no footer and no notes`);
        await checkLongPage(page, base, vp, scheme, check);

        // Extra states on representative viewports.
        if (vp.name === '1280x720' || vp.name === '390x844' || (vp.name === '820x1180' && scheme === 'light')) {
          await setState(base, {
            state: 'stale',
            caption: 'Low mist cleared before noon; left a pale shell near the bend',
            ageSeconds: 9 * 86400,
          });
          await page.goto(`${base}/#/chat`);
          await page.waitForTimeout(120);
          await page.goto(`${base}/#/workspace/novies-place`);
          await page.waitForSelector('[data-snapshot-state="stale"]', { timeout: 15000 });
          await page.waitForTimeout(300);
          const staleCount = await page.locator('[data-novies-place-stale]').count();
          check(staleCount === 1, `${vp.name}/${scheme} exactly one stale badge node in DOM`, { staleCount });
          const staleText = await page.locator('[data-novies-place-stale]').innerText();
          check(staleText.includes('9 days'), `${vp.name}/${scheme} stale badge reads 9 days`, { staleText });
          await page.screenshot({ path: path.join(OUT, `${vp.name}-${scheme}-stale.png`), fullPage: false });

          if (vp.name === '1280x720' || (vp.name === '390x844' && scheme === 'light')) {
            await setState(base, { state: 'missing' });
            await page.goto(`${base}/#/chat`);
            await page.waitForTimeout(120);
            await page.goto(`${base}/#/workspace/novies-place`);
            await page.waitForSelector('[data-snapshot-state="missing"]', { timeout: 15000 });
            await page.waitForTimeout(250);
            await page.screenshot({ path: path.join(OUT, `${vp.name}-${scheme}-missing.png`), fullPage: false });

            if (vp.name === '1280x720' && scheme === 'light') {
              await setState(base, { state: 'invalid' });
              await page.goto(`${base}/#/chat`);
              await page.waitForTimeout(120);
              await page.goto(`${base}/#/workspace/novies-place`);
              await page.waitForSelector('[data-snapshot-state="invalid"]', { timeout: 15000 });
              await page.waitForTimeout(250);
              await page.screenshot({ path: path.join(OUT, `${vp.name}-${scheme}-invalid.png`), fullPage: false });
            }

            if (vp.isMobile) {
              const moreBtn = page.locator('[data-more-trigger], button[aria-label="More"], button:has-text("More")').first();
              if (await moreBtn.count()) {
                await moreBtn.click();
                await page.waitForTimeout(350);
                const tile = page.locator('[data-more-workspace="novies-place"]');
                const exists = (await tile.count()) > 0;
                check(exists, `${vp.name}/${scheme} phone More sheet includes Novie's Place tile`);
                if (exists) {
                  const box = await tile.boundingBox();
                  check(box && box.height >= 44 && box.width >= 44, `${vp.name}/${scheme} phone More tile >= 44x44px`, box);
                }
                await page.screenshot({ path: path.join(OUT, `${vp.name}-${scheme}-more-sheet.png`), fullPage: false });
                await page.keyboard.press('Escape');
                await page.waitForTimeout(200);
              }
            }

            await page.goto(`${base}/#/settings/tokens`);
            await page.waitForSelector('[data-diary-lock-note]', { timeout: 10000 }).catch(async () => {
              await page.goto(`${base}/#/settings`);
              await page.waitForTimeout(300);
              const navBtn = page.getByRole('button', { name: /Service tokens/i }).first();
              if (await navBtn.count()) await navBtn.click();
              await page.waitForSelector('[data-diary-lock-note]', { timeout: 15000 });
            });
            await page.waitForTimeout(250);
            const noteOv = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
            check(noteOv <= 1, `${vp.name}/${scheme} settings note no overflow`, { noteOv });
            await page.screenshot({ path: path.join(OUT, `${vp.name}-${scheme}-settings-note.png`), fullPage: false });
          }
        }

        await ctx.close();
      }
    }

    // Locale stress checks on desktop & tablet headers.
    await setState(base, {
      state: 'ok',
      caption: 'Morning walk - clear tide, smooth stones by the jetty',
      ageSeconds: 7200,
    });
    for (const loc of STRESS_LOCALES) {
      await setLocale(base, loc);
      for (const vp of VIEWPORTS.filter((v) => !v.isMobile)) {
        const ctx = await browser.newContext({ viewport: vp.viewport, hasTouch: vp.hasTouch, colorScheme: 'light', locale: loc });
        const page = await ctx.newPage();
        page.on('pageerror', (e) => pageErrors.push(`${vp.name}/${loc}: ${e.message}`));
        await page.goto(`${base}/#/workspace/novies-place`);
        await page.waitForTimeout(400);
        await signIn(page);
        if (!page.url().includes('#/workspace/novies-place')) await page.goto(`${base}/#/workspace/novies-place`);
        await page.waitForSelector('[data-snapshot-state="ok"]', { timeout: 15000 });
        await page.waitForTimeout(300);
        const col = await checkHeaderNoCollision(page);
        check(col.ok, `${vp.name}/${loc} header no collision`, col);
        if (loc === 'de-DE' && (vp.name === '1280x720' || vp.name === '820x1180')) {
          await page.screenshot({ path: path.join(OUT, `${vp.name}-${loc}-header.png`), fullPage: false });
        }
        await ctx.close();
      }
    }
    // The longest labels on the smallest screens: the notes and the footer of a long page in German.
    await setLocale(base, 'de-DE');
    for (const vp of VIEWPORTS.filter((v) => v.isMobile)) {
      const ctx = await browser.newContext({ viewport: vp.viewport, isMobile: true, hasTouch: true, colorScheme: 'light', locale: 'de-DE' });
      const page = await ctx.newPage();
      page.on('pageerror', (e) => pageErrors.push(`${vp.name}/de-DE long: ${e.message}`));
      await setState(base, { state: 'ok', snapshot: 'qa00000000000005', parts: 3, covered: 1, hiddenBytes: 2500, stylesDropped: 1 });
      await page.goto(`${base}/#/workspace/novies-place`);
      await page.waitForTimeout(400);
      await signIn(page);
      if (!page.url().includes('#/workspace/novies-place')) await page.goto(`${base}/#/workspace/novies-place`);
      await page.waitForSelector('[data-novies-place-more]', { timeout: 15000 });
      await page.waitForTimeout(300);
      const m = await page.evaluate(() => {
        const inside = (q) => { const r = document.querySelector(q).getBoundingClientRect(); return r.left >= 0 && r.right <= window.innerWidth + 1; };
        return { over: document.documentElement.scrollWidth - document.documentElement.clientWidth, more: inside('[data-novies-place-more]'), covered: inside('[data-novies-place-covered]'), frame: document.querySelector('[data-workspace-frame]').getBoundingClientRect().height };
      });
      check(m.over <= 1 && m.more && m.covered && m.frame >= vp.viewport.height * 0.4, `${vp.name}/de-DE long page: labels fit and the page keeps its room`, m);
      await page.screenshot({ path: path.join(OUT, `${vp.name}-de-DE-long.png`), fullPage: false });
      await ctx.close();
    }
    await setState(base, { ...ONE_PART, snapshot: 'qa00000000000001' });
    await setLocale(base, 'en-GB');

    // Isolated hostile-HTML sandbox check: CSP sandbox; must block scripts and prevent any external response.
    const hostileResponses = [];
    const hostileBlocked = [];
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 720 }, colorScheme: 'light' });
      const hp = await ctx.newPage();
      hp.on('response', (r) => {
        const u = r.url();
        if (!u.startsWith(base) && !u.startsWith('data:') && !u.startsWith('about:') && !u.startsWith('blob:')) {
          hostileResponses.push(u);
        }
      });
      hp.on('requestfailed', (r) => {
        const u = r.url();
        if (!u.startsWith(base)) hostileBlocked.push({ url: u, reason: r.failure()?.errorText || '' });
      });
      await setState(base, { state: 'hostile' });
      await hp.goto(`${base}/app/novies-place/`);
      await hp.waitForTimeout(400);
      const pwned = await hp.evaluate(() => window.__pwned ?? null);
      check(pwned === null, 'hostile HTML script blocked by direct CSP sandbox;', { pwned });
      check(hostileResponses.length === 0, 'hostile HTML receives zero external responses under CSP sandbox;', hostileResponses);
      check(hostileBlocked.some((x) => x.url.includes('evil.invalid') && /csp/i.test(x.reason)), 'hostile external image actively blocked by CSP', hostileBlocked);
      await ctx.close();
      await setState(base, { state: 'ok' });
    }

    // Filter out expected pre-sign-in 401 and stub-only /api/inference/queue 404.
    const unexpectedConsoleErrors = consoleErrors.filter((e) => !e.includes('/api/auth/session') && !e.includes('/api/inference/queue'));
    check(externalRequests.length === 0, 'zero external network requests', externalRequests);
    check(pageErrors.length === 0, 'zero page errors', pageErrors);
    check(unexpectedConsoleErrors.length === 0, 'zero unexpected console errors', unexpectedConsoleErrors);

    fs.writeFileSync(path.join(OUT, 'qa-results.json'), JSON.stringify({ failed, results, externalRequests, pageErrors, consoleErrors }, null, 2));
    console.log(`\nSUMMARY: ${failed === 0 ? 'ALL PASS' : `${failed} FAILED`} (${results.length} checks) -> ${OUT}`);
    process.exitCode = failed === 0 ? 0 : 1;
  } finally {
    if (browser) await browser.close();
    await stopStub(child);
  }
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
