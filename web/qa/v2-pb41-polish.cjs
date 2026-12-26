#!/usr/bin/env node
// Playwright verification + screenshots for the PB41 UI polish batch (web#297 R4-1..R4-5, R5-1..R5-4; Round 1 bug 5 and the filing card) at
// 1280x800 and 390x844 (touch), light and dark. Every wait is on an element that only appears after the change it checks. The slot provider_missing
// notice (noevia-rs#902) is checked by qa/v2-ai-slots.cjs. A fresh stub (QA_FRAMING=1, QA_MEMBER_CODE=1) per viewport, so each run starts from the
// same chats.
//   npm run build && QA_SHOTS=<dir> node qa/v2-pb41-polish.cjs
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
const sse = (...evs) => evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('');

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch { /* not yet */ }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('stub server did not start');
}

async function signIn(p, username) {
  await p.locator('button:has-text("Use a password instead"), input[autocomplete^="username"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
  if (await p.locator('textarea[aria-label="Message"]').count()) return;
  const use = p.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await p.locator('input[autocomplete^="username"]').fill(username);
  await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await p.locator('button[type=submit]').click();
  await p.locator('textarea[aria-label="Message"], button:has-text("Set up later")').first().waitFor({ state: 'visible', timeout: 15000 });
  const later = p.getByRole('button', { name: 'Set up later' });
  if (await later.count()) { await later.click(); await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 }); }
}

async function newPage(browser, opts, username) {
  await fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' }).catch(() => undefined);
  const ctx = await browser.newContext(opts);
  const p = await ctx.newPage();
  p.on('pageerror', (e) => fail(`page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, username);
  return { ctx, p };
}

async function runViewport(browser, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = (loc) => (phone ? loc.tap() : loc.click());
  // On the phone the chat list is in the Chat menu.
  const openList = async (p) => {
    if (!phone) return;
    if (await p.locator('section[aria-label="All chats"]').isVisible().catch(() => false)) return;
    await tap(p.locator('main [data-menu-button]'));
    await p.locator('section[aria-label="All chats"]').waitFor({ state: 'visible', timeout: 10000 });
  };
  const rowMenu = async (p, title, item) => {
    await tap(p.locator(`button[aria-label="${title} actions"]`).first());
    await tap(p.getByRole('menuitem', { name: item, exact: true }));
  };

  // These checks are about chat replies: a composer left in Task mode (the phone keeps the last mode) is put back to Chat first.
  const chatMode = async (pg) => {
    const trigger = pg.locator('[data-mode-trigger="codeTask"]:visible');
    if (await trigger.count()) {
      await tap(trigger.first());
      await tap(pg.getByRole('menuitem', { name: 'Chat' }));
      await pg.locator('[data-mode-trigger="chat"]:visible').waitFor({ timeout: 10000 });
    }
    const radio = pg.locator('[role="radio"][data-mode="chat"][aria-checked="false"]:visible');
    if (await radio.count()) { await tap(radio.first()); await pg.locator('[role="radio"][data-mode="chat"][aria-checked="true"]:visible').waitFor({ timeout: 10000 }); }
  };

  // Send, and wait for the message to show as sent (a fresh phone page can swallow the first tap while it settles).
  const send = async (pg) => {
    const before = await pg.locator('[data-role="user"]').count();
    for (let i = 0; i < 3; i++) {
      await pg.locator('button[aria-label="Send"]:not([disabled])').click();
      try { await pg.waitForFunction((n) => document.querySelectorAll('[data-role="user"]').length > n, before, { timeout: 5000 }); return; } catch { /* try again */ }
    }
    throw new Error('the message was not sent');
  };

  const { ctx, p } = await newPage(browser, opts, 'qa-v2');

  // ── R4-1: delete the open chat; the app leaves it only after the DELETE settles, and a reload logs no aborted DELETE ──
  {
    const failedDeletes = [];
    p.on('requestfailed', (r) => { if (r.method() === 'DELETE') failedDeletes.push(`${r.failure()?.errorText} ${new URL(r.url()).pathname}`); });
    let deleteStarted = false;
    await p.route('**/api/freechats/qa-c2', async (route) => {
      if (route.request().method() !== 'DELETE') return route.continue();
      deleteStarted = true;
      await new Promise((r) => setTimeout(r, 1500));
      return route.continue();
    });
    await p.goto(`${BASE}/ui-v2.html#/chat/qa-c2`);
    await p.locator('[data-role="assistant"], textarea[aria-label="Message"]').first().waitFor({ state: 'visible', timeout: 10000 });
    await openList(p);
    await rowMenu(p, 'QA V2 grocery plan', 'Delete');
    await tap(p.getByRole('alertdialog').getByRole('button', { name: 'Delete', exact: true }));
    // Wait (bounded) for the DELETE to reach the route, then check at once: it is held 1500 ms there. A fixed
    // 500 ms budget could run out before a loaded runner had even sent it (test purge 2026-12-06).
    for (let i = 0; i < 400 && !deleteStarted; i++) await p.waitForTimeout(25);
    check(deleteStarted && new URL(p.url()).hash === '#/chat/qa-c2', `${tag}: R4-1 the open chat stays while its DELETE is in flight (${new URL(p.url()).hash})`);
    await p.waitForFunction(() => window.location.hash === '#/chat', null, { timeout: 10000 });
    pass(`${tag}: R4-1 a new chat opens once the DELETE has settled`);
    await p.unroute('**/api/freechats/qa-c2');
    await p.reload({ waitUntil: 'domcontentloaded' });
    await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 15000 });
    await openList(p);
    await p.locator('button[aria-label="QA V2 KV offload notes actions"]').first().waitFor({ state: 'visible', timeout: 10000 });
    check(await p.locator('button[aria-label="QA V2 grocery plan actions"]').count() === 0, `${tag}: R4-1 the chat is gone after the reload`);
    check(failedDeletes.length === 0, `${tag}: R4-1 no DELETE logged as failed after the reload (${failedDeletes.join(' | ') || 'none'})`);
    await shot(p, `r4-1-delete-done-${tag}`);
  }

  // ── R4-2: Unarchive returns to the main list with the chat scrolled to and marked ──
  {
    await openList(p);
    await tap(p.locator('section[aria-label="All chats"] button', { hasText: 'Archived chats' }).first());
    await p.locator('button[aria-label="QA V2 archived chat actions"]').first().waitFor({ state: 'visible', timeout: 10000 });
    await shot(p, `r4-2-archived-list-${tag}`);
    await rowMenu(p, 'QA V2 archived chat', 'Unarchive');
    const restored = p.locator('[data-chat-row="qa-c3"][data-restored]');
    await restored.waitFor({ state: 'visible', timeout: 10000 });
    check(await p.locator('section[aria-label="All chats"] button', { hasText: 'Back to chats' }).count() === 0, `${tag}: R4-2 back in the main list`);
    check(await restored.isVisible() && (await restored.boundingBox()) !== null, `${tag}: R4-2 the restored chat is visible and marked`);
    await shot(p, `r4-2-unarchived-${tag}`);
  }

  // ── R4-5: Spaces left the sidebar (owner, 2026-12-08): no search results for it, and a direct link still opens ──
  {
    // The phone's chat sheet has no search button; Ctrl+K (the shell's shortcut) opens the sheet with its search field, as on a hardware keyboard.
    if (phone) await p.keyboard.press('Control+k');
    else await tap(p.locator('button[aria-label="Search chats"]:visible').first());
    const box = p.locator('input[aria-label^="Search chats by title"]').first();
    await box.waitFor({ state: 'visible', timeout: 10000 });
    await box.fill('meeting');
    await p.waitForTimeout(900);
    check(await p.locator('[role=group][aria-label="Spaces"]').count() === 0, `${tag}: R4-5 the rail search offers no Spaces`);
    await box.press('Escape');
    if (phone) await p.keyboard.press('Escape');
    await p.evaluate(() => { window.location.hash = '#/spaces/sp-notes'; });
    await p.waitForTimeout(600);
    check(await p.evaluate(() => window.location.hash) === '#/spaces/sp-notes', `${tag}: R4-5 a direct Space link still opens`);
  }

  // ── R5-1, R5-3, R5-2: a reply with the thinking-budget notice and web sources; Regenerate shows "Answer 2 of 2" ──
  {
    let calls = 0;
    await p.route('**/api/chat', async (route) => {
      if (route.request().method() !== 'POST') return route.continue();
      calls += 1;
      const answer = calls === 1 ? 'Node 24 is the current release line.' : 'The current line is Node 24.';
      return route.fulfill({ status: 200, contentType: 'text/event-stream', body: sse(
        // web#303: a long model name and usage give the action row the long stats line that squeezed the pager live.
        { type: 'meta', model: 'Synthetic-27B-UD-Q4_K_XL-long-model-name', route: 'fast' },
        { type: 'tool', index: 0, name: 'search_tool', args: '{"query":"current node"}' },
        // The live shape (web#307): the server's shortening note, then the search JSON.
        { type: 'tool_result', index: 0, name: 'search_tool', public: true, text: '[compacted: long values shortened.] ' + JSON.stringify({ query: 'current node', results: [
          { url: 'https://nodejs.org/en/about/previous-releases', title: 'Node.js previous releases', content: 'Node 24 is the current release line.' },
          { url: 'https://www.example.org/node-24-notes', title: 'Node 24 notes', content: 'What changed in Node 24.' },
        ] }) },
        { type: 'warning', text: 'Thinking reached its budget, so the answer was written without further reasoning.' },
        { type: 'delta', text: answer },
        { type: 'usage', promptTokens: 1200, completionTokens: 6, totalTokens: 1206, tokensPerSecond: 33.7 },
        { type: 'telemetry', timeToFirstToken: 6.61 },
        { type: 'done', model: 'Synthetic-27B-UD-Q4_K_XL-long-model-name' },
      ) });
    });
    await p.goto(`${BASE}/ui-v2.html#/chat`);
    await p.reload({ waitUntil: 'domcontentloaded' }); // a hash-only goto keeps the old page; a fresh composer takes the text
    await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 15000 });
    await chatMode(p);
    await p.locator('textarea[aria-label="Message"]').fill('QA polish: which Node line is current?');
    await send(p);
    const notice = p.locator('[data-role="assistant"] [role="note"]').last();
    await notice.waitFor({ state: 'visible', timeout: 15000 }).catch(async (e) => {
      await shot(p, `diag-r5-${tag}`);
      console.log(`DIAG ${tag}: calls=${calls} url=${p.url()} assistants=${await p.locator('[data-role="assistant"]').count()} notes=${await p.locator('[role="note"]').count()} text=${JSON.stringify((await p.locator('body').innerText()).slice(0, 600))}`);
      throw e;
    });
    check((await notice.innerText()).includes('Thinking reached its budget'), `${tag}: R5-1 the budget line is a notice`);
    const fontPx = await notice.evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
    check(fontPx <= 12.5, `${tag}: R5-1 the notice is small (${fontPx}px)`);
    const after = await notice.evaluate((el) => { const prose = el.parentElement.querySelector('.text-prose'); return !!prose && !!(prose.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING); });
    check(after, `${tag}: R5-1 the notice comes after the answer`);
    const sources = p.locator('[data-role="assistant"] [role="group"][aria-label="Sources"]').last();
    await sources.locator('a[data-web-source]').first().waitFor({ state: 'visible', timeout: 10000 });
    const webChips = await sources.locator('a[data-web-source]').evaluateAll((els) => els.map((e) => ({ text: (e.textContent || '').trim(), href: e.getAttribute('href') || '' })));
    check(
      webChips.map((c) => c.text).join(',') === 'Node.js previous releases,Node 24 notes'
      && webChips.map((c) => c.href).join(',') === 'https://nodejs.org/en/about/previous-releases,https://www.example.org/node-24-notes',
      `${tag}: R5-3 Sources lists the two pages with titles and URLs (${webChips.map((c) => `${c.text} -> ${c.href}`).join(' | ')})`,
    );
    check(!(await sources.innerText()).includes('search_tool'), `${tag}: R5-3 no tool name in the Sources row`);
    // web#307: the opened search card lists its pages as links a thumb can open, the raw JSON one tap away.
    await tap(p.locator('[data-live-steps="over"] [data-steps-toggle]').last());
    await p.waitForTimeout(600);
    const searchRow = p.locator('[data-steps-list] li[data-step-call="search_tool"] button').last();
    await tap(searchRow);
    const page = p.locator('a[data-tool-page]').first();
    await page.waitFor({ state: 'visible', timeout: 10000 }).catch(() => undefined); // the check below reports a card without links
    const pageLinks = await p.locator('a[data-tool-page]').evaluateAll((els) => els.map((e) => ({ href: e.getAttribute('href'), h: Math.round(e.getBoundingClientRect().height) })));
    check(pageLinks.length === 2 && pageLinks[0].href === 'https://nodejs.org/en/about/previous-releases', `${tag}: web#307 the search card lists 2 page links (${pageLinks.map((x) => x.href).join(', ')})`);
    if (phone) check(pageLinks.length > 0 && pageLinks.every((x) => x.h >= 44), `${tag}: web#307 each page link is a 44 px tap target (${pageLinks.map((x) => x.h).join('/') || 'no links'} px)`);
    if (pageLinks.length) { await page.scrollIntoViewIfNeeded(); await shot(p, `web307-search-card-${tag}`); } // no link to scroll to is already a failed check above
    await tap(searchRow);
    await tap(p.locator('[data-live-steps="over"] [data-steps-toggle]').last());
    const chip = await sources.locator('a[data-web-source]').first().evaluate((el) => { const r = el.getBoundingClientRect(); const a = getComputedStyle(el, '::after'); return { h: r.height, hitH: a.content === 'none' ? r.height : parseFloat(a.height) }; });
    check(chip.h <= 28, `${tag}: R5-3 a source chip stays chip-sized (${chip.h}px)`);
    if (tag.endsWith('390')) check(chip.hitH >= 44, `${tag}: R5-3 a source chip's hit area is at least 44px on a phone (${chip.hitH}px)`);
    await notice.scrollIntoViewIfNeeded();
    await shot(p, `r5-1-r5-3-notice-sources-${tag}`);
    // The filing suggestion for this new chat stands after its first answer.
    const card = p.locator('section[aria-label="Suggested project and tags"]');
    if (await card.count()) await shot(p, `r1-filing-card-first-message-${tag}`);
    await tap(p.locator('[data-role="assistant"] button[aria-label="Regenerate"]').last());
    const pager = p.locator('[data-role="assistant"] [role="group"][aria-label="Answer 2 of 2"]').last();
    await pager.waitFor({ state: 'visible', timeout: 15000 });
    check((await pager.locator('span[title="Answer 2 of 2"]').innerText()) === '2 / 2', `${tag}: R5-2 the pager reads 2 / 2 with the tooltip "Answer 2 of 2"`);
    const counter = await pager.locator('span[title="Answer 2 of 2"]').evaluate((el) => ({ lines: el.getClientRects().length, h: Math.round(el.getBoundingClientRect().height) }));
    check(counter.lines === 1 && counter.h <= 20, `${tag}: web#303 the 2 / 2 counter stays on one line beside the stats (${counter.lines} line(s), ${counter.h}px)`);
    await pager.scrollIntoViewIfNeeded();
    await pager.locator('span[title="Answer 2 of 2"]').hover().catch(() => undefined);
    await shot(p, `r5-2-pager-${tag}`);
    await p.unroute('**/api/chat');
  }

  // ── Round 1 bug 5: Stop before any text; no filing card on the empty reply ──
  {
    await p.route('**/api/chat', async (route) => {
      if (route.request().method() !== 'POST') return route.continue();
      await new Promise((r) => setTimeout(r, 20000)); // no answer until Stop aborts the request
      return route.abort().catch(() => undefined);
    });
    await p.goto(`${BASE}/ui-v2.html#/chat`);
    await p.reload({ waitUntil: 'domcontentloaded' }); // a hash-only goto keeps the old page; a fresh composer takes the text
    await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 15000 });
    await chatMode(p);
    await p.locator('textarea[aria-label="Message"]').fill('QA polish: plan dinners for the week');
    await send(p);
    await tap(p.locator('button[aria-label="Stop generating"]'));
    const stopped = p.locator('[data-role="assistant"] [data-stopped="true"]').last();
    await stopped.waitFor({ state: 'visible', timeout: 15000 });
    check((await stopped.innerText()).includes('Stopped before answering.'), `${tag}: Round 1 the empty stopped reply says "Stopped before answering."`);
    check(await p.locator('section[aria-label="Suggested project and tags"]').count() === 0, `${tag}: Round 1 no filing card on the empty reply`);
    await shot(p, `r1-stopped-before-answer-${tag}`);
    await p.unroute('**/api/chat');
  }

  // ── R4-3: Settings switches on the phone keep their 24 px track and answer a tap 44 px tall ──
  if (phone) {
    for (const page of ['appearance', 'layout', 'privacy', 'memory', 'account']) {
      await p.goto(`${BASE}/ui-v2.html#/settings/${page}`);
      // Settings renders as a full page on phones (a dialog only on wider screens).
      if (page === 'appearance') { const colors = p.locator('[data-ap="colors"] h3 button'); await colors.waitFor({ state: 'visible', timeout: 10000 }); await colors.click(); } // its switch is in Colors
      const sw = p.locator('main [role="switch"]:visible, [role="dialog"] [role="switch"]:visible');
      await sw.first().waitFor({ state: 'visible', timeout: 10000 });
      // A switch stays disabled until its page has read its value (Memory: until the memory settings answer), which takes longer than a fixed pause
      // when several scripts run at once: wait for one that can be used, then let the rest of the page settle.
      await p.locator('main [role="switch"]:enabled, [role="dialog"] [role="switch"]:enabled').first().waitFor({ state: 'visible', timeout: 10000 }).catch(() => undefined);
      await p.waitForTimeout(300);
      // End SettingsPage's #section anchor-hold (which yields to the first wheel/touch/pointer/key) before scrolling each switch into view.
      await p.evaluate(() => { window.dispatchEvent(new Event('wheel', { bubbles: true })); });
      const res = [];
      for (const el of await sw.all()) {
        if (!(await el.isVisible()) || (await el.isDisabled())) continue; // a switch the browser cannot use (notifications in a headless browser) takes no tap
        await el.evaluate((e) => e.scrollIntoView({ block: 'center', behavior: 'instant' })); // the whole 44 px band in view, not just the track
        res.push(await el.evaluate((e) => {
          const r = e.getBoundingClientRect();
          const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
          const misses = [cy - 21, cy, cy + 21].map((y) => { const at = document.elementFromPoint(cx, y); return !!at && (at === e || e.contains(at) || !!at.closest('label')?.contains(e)) ? '' : `${Math.round(y - cy)}:${at ? at.tagName.toLowerCase() + (at.getAttribute('aria-label') ? `[${at.getAttribute('aria-label')}]` : '') : 'none'}`; }).filter(Boolean);
          return { h: Math.round(r.height), ok: misses.length === 0, name: `${e.getAttribute('aria-label') || e.id || ''} (${misses.join(' ')})` };
        }));
      }
      if (page === 'layout') {
        // web#308: every Screen layout segment keeps its label inside its own pill and inside the screen.
        const seg = await p.locator('[role="radiogroup"][aria-label="Screen layout"] [role="radio"]').evaluateAll((els) => els.map((e) => { const r = e.getBoundingClientRect(); return { t: e.textContent, spill: e.scrollWidth > e.clientWidth + 1, out: r.left < 0 || r.right > window.innerWidth }; }));
        check(seg.length === 3 && seg.every((x) => !x.spill && !x.out), `${tag}: web#308 Screen layout labels stay inside their pills (${seg.map((x) => `${x.t}${x.spill ? ' spills' : ''}${x.out ? ' off-screen' : ''}`).join(' | ')})`);
      }
      const bad = res.filter((r) => !r.ok);
      check(res.length > 0 && bad.length === 0, `${tag}: R4-3 ${page}: ${res.length} switches, each answers a tap 21 px above and below its centre (track ${res.map((r) => r.h).join('/')} px)${bad.length ? `; misses: ${bad.map((b) => b.name).join(', ')}` : ''}`);
      await shot(p, `r4-3-settings-${page}-${tag}`);
    }
  }
  await ctx.close();

  // ── R4-4: a member's Code tab with no tasks: one read-only empty state ──
  {
    const { ctx: mctx, p: m } = await newPage(browser, opts, 'qa-member');
    await m.route('**/api/projects/proj-qa1/code', async (route) => {
      if (route.request().method() !== 'GET') return route.continue();
      const res = await route.fetch();
      const body = await res.json();
      return route.fulfill({ response: res, json: { ...body, tasks: [] } });
    });
    await m.goto(`${BASE}/ui-v2.html#/projects/proj-qa1/code`);
    const empty = m.getByText('No tasks yet. When an administrator starts one, it shows here.');
    await empty.waitFor({ state: 'visible', timeout: 15000 });
    check(await m.getByText(/Describe one above/).count() === 0, `${tag}: R4-4 no "Describe one above" for a member`);
    check(await m.getByText('Only an administrator can start or answer tasks.').count() === 1, `${tag}: R4-4 the read-only line, once`);
    await shot(m, `r4-4-member-code-empty-${tag}`);
    await mctx.close();
  }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
    for (const colorScheme of ['light', 'dark']) {
      for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme }]) {
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_FRAMING: '1', QA_MEMBER_CODE: '1' }, stdio: 'ignore' });
        try {
          await waitUp();
          await runViewport(browser, opts);
        } catch (e) {
          fail(`${colorScheme}-${opts.viewport.width}: ${e.stack || e.message}`);
        } finally {
          server.kill();
          await new Promise((r) => server.once('exit', r));
        }
      }
    }
  } catch (e) {
    fail(`run: ${e.stack || e.message}`);
  } finally {
    if (browser) await browser.close();
  }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
