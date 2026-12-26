#!/usr/bin/env node
// Playwright proof + screenshots for v2 native steer & message queue strip (feat/v2-steer-queue-strip)
// on desktop (1280x800, light/dark) and phone (390x844, touch, light/dark), plus reduced-motion (0s)
// and verified zero-/hermes/-requests guarantee from real Playwright browser requests.
//   npm run build && QA_SHOTS=<dir> node qa/v2-steer-queue.cjs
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

let passed = 0;
let failed = 0;
const pass = (m) => { passed += 1; console.log(`PASS: ${m}`); };
const fail = (m) => { failed += 1; console.log(`FAIL: ${m}`); };
const check = (ok, m) => (ok ? pass(m) : fail(m));
const shot = async (p, name) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

async function waitUp() {
  for (let i = 0; i < 100; i += 1) {
    try { if ((await fetch(`${BASE}/api/ready`)).status < 500) return; } catch {}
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
  if (await later.count()) {
    await later.click();
    await p.locator('textarea[aria-label="Message"]').waitFor({ state: 'visible', timeout: 10000 });
  }
}

async function startHeldChat(p, tap, promptText) {
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.locator('textarea[aria-label="Message"]:visible').waitFor({ state: 'visible', timeout: 15000 });
  const trigger = p.locator('[data-mode-trigger="codeTask"]:visible');
  if (await trigger.count()) { await tap(trigger.first()); await tap(p.getByRole('menuitem', { name: 'Chat' })); await p.locator('[data-mode-trigger="chat"]:visible').waitFor({ timeout: 10000 }); }
  const radio = p.locator('[role="radio"][data-mode="chat"][aria-checked="false"]:visible');
  if (await radio.count()) { await tap(radio.first()); await p.locator('[role="radio"][data-mode="chat"][aria-checked="true"]:visible').waitFor({ timeout: 10000 }); }
  await p.locator('textarea[aria-label="Message"]:visible').fill(promptText);
  let sent = false;
  for (let i = 0; i < 3 && !sent; i += 1) {
    await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
    sent = await p.locator('[data-role="user"]', { hasText: promptText }).first().waitFor({ state: 'visible', timeout: 5000 }).then(() => true, () => false);
  }
  if (!sent) throw new Error('held message was not sent');
  await p.locator('[data-role="assistant"]', { hasText: 'Working on your synthetic request' }).last().waitFor({ state: 'visible', timeout: 15000 });
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  return decodeURIComponent(new URL(p.url()).hash.replace(/^#\/chat\//, ''));
}

async function runOn(p, opts) {
  const kind = opts.hasTouch ? 'phone' : 'desktop';
  const tag = `${kind}-${opts.colorScheme}`;
  const tap = (loc) => (opts.hasTouch ? loc.tap() : loc.click());
  const browserReqs = [];
  p.on('request', (r) => {
    const pathname = new URL(r.url()).pathname;
    if (pathname.startsWith('/api/') || pathname.startsWith('/hermes/')) {
      browserReqs.push({ method: r.method(), path: pathname });
    }
  });
  const countChatPosts = () => browserReqs.filter((r) => r.path === '/api/chat' && r.method === 'POST').length;
  const waitForChatPosts = async (expected) => {
    const deadline = Date.now() + 10000;
    while (countChatPosts() < expected && Date.now() < deadline) {
      await p.waitForTimeout(25);
    }
    return countChatPosts();
  };
  const waitForHeldCount = async (expected) => {
    await p.waitForFunction(
      (n) => [...document.querySelectorAll('[data-role="assistant"]')].filter((el) => (el.textContent || '').includes('Working on your synthetic request')).length >= n,
      expected,
      { timeout: 10000 },
    );
  };

  await p.emulateMedia({ colorScheme: opts.colorScheme, reducedMotion: 'reduce' });
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');

  await startHeldChat(p, tap, 'holdstream first synthetic prompt');
  await p.locator('button[aria-label="Queue message"]:visible').waitFor({ state: 'visible', timeout: 10000 });
  await p.locator('button[aria-label="Stop and send now"]:visible').waitFor({ state: 'visible', timeout: 10000 });
  const box = p.locator('textarea[aria-label="Message"]:visible');

  // Verify reduced-motion is honored (0s)
  const motionDur = await p.locator('.forced-outline').first().evaluate((el) => getComputedStyle(el).transitionDuration);
  check(motionDur === '0s' || motionDur === '0ms', `${tag}: reduced-motion honors 0s transition (${motionDur})`);

  // 1. Enqueue two follow-up prompts (Slice 1 client-side per-chat queue)
  await box.fill('holdstream Follow-up one promote');
  await tap(p.locator('button[aria-label="Queue message"]:enabled:visible'));
  await p.locator('[data-queue-strip="true"]').waitFor({ state: 'visible', timeout: 10000 });

  await box.fill('Follow-up two queued message');
  await tap(p.locator('button[aria-label="Queue message"]:enabled:visible'));
  await p.waitForFunction(() => document.querySelectorAll('[data-queue-item]').length === 2, null, { timeout: 10000 });
  check((await box.inputValue()) === '', `${tag}: composer draft cleared after enqueue`);

  // Indexed aria-labels check (Follow-up 7)
  check((await p.locator('button[aria-label="Edit queued message 2"]').count()) === 1, `${tag}: row buttons include item index`);

  await shot(p, `${tag}-strip`);

  // 2. Inline edit item 2 -> Escape cancels, then check phone input sizing (Follow-up 6) & save
  await tap(p.locator('button[aria-label="Edit queued message 2"]'));
  const editInput = p.locator('textarea[aria-label="Edit queued message 2 text"]');
  await editInput.waitFor({ state: 'visible', timeout: 5000 });
  if (opts.hasTouch) {
    const metrics = await editInput.evaluate((el) => {
      const r = el.getBoundingClientRect();
      const cs = getComputedStyle(el);
      return { height: r.height, fontSize: parseFloat(cs.fontSize) };
    });
    check(metrics.height >= 43.5, `${tag}: mobile edit input height >= 44px (${metrics.height.toFixed(1)}px)`);
    check(metrics.fontSize >= 16, `${tag}: mobile edit input fontSize >= 16px (${metrics.fontSize}px)`);
    if (opts.colorScheme === 'light') await shot(p, `${tag}-edit`);
  }
  await editInput.fill('Temp edit');
  await editInput.press('Escape');
  await editInput.waitFor({ state: 'detached', timeout: 5000 });

  await tap(p.locator('button[aria-label="Edit queued message 2"]'));
  await p.locator('textarea[aria-label="Edit queued message 2 text"]').fill('Edited follow-up two');
  await tap(p.locator('[data-queue-item]').nth(1).locator('button:has-text("Save")'));
  await p.locator('[data-queue-item]').nth(1).locator('text=Edited follow-up two').waitFor({ state: 'visible', timeout: 5000 });

  // 3. Reorder item 2 up then back down
  await tap(p.locator('button[aria-label="Move queued message 2 up"]'));
  await p.locator('[data-queue-item]').first().locator('text=Edited follow-up two').waitFor({ state: 'visible', timeout: 5000 });
  await tap(p.locator('button[aria-label="Move queued message 2 up"]'));
  await p.locator('[data-queue-item]').first().locator('text=holdstream Follow-up one promote').waitFor({ state: 'visible', timeout: 5000 });

  // 4. Layout checks: zero overflow, zero overlap, phone >= 44px touch targets
  const phone = !!opts.hasTouch;
  const layoutCheck = await p.evaluate((isPhone) => {
    const overflow = document.documentElement.scrollWidth > window.innerWidth + 1;
    const strip = document.querySelector('[data-queue-strip="true"]');
    const targets = [
      ...document.querySelectorAll('button[aria-label="Stop and send now"], button[aria-label="Queue message"], button[aria-label="Stop generating"]'),
      ...(strip ? [...strip.querySelectorAll('button')] : []),
    ].filter((el) => el.offsetParent !== null && !el.disabled);
    const small = [];
    const boxes = targets.map((el) => {
      const r = el.getBoundingClientRect();
      const label = el.getAttribute('aria-label') || el.textContent.trim();
      if (isPhone && (r.width < 43.5 || r.height < 43.5)) small.push(`${label} (${Math.round(r.width)}x${Math.round(r.height)})`);
      return { label, left: r.left, right: r.right, top: r.top, bottom: r.bottom };
    });
    const overlaps = [];
    for (let i = 0; i < boxes.length; i += 1) {
      for (let j = i + 1; j < boxes.length; j += 1) {
        const a = boxes[i];
        const b = boxes[j];
        const ox = Math.min(a.right, b.right) - Math.max(a.left, b.left);
        const oy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (ox > 1 && oy > 1) overlaps.push(`${a.label} <-> ${b.label} (${Math.round(ox)}x${Math.round(oy)})`);
      }
    }
    return { overflow, small, overlaps };
  }, phone);
  check(!layoutCheck.overflow, `${tag}: zero horizontal overflow at viewport width`);
  check(layoutCheck.overlaps.length === 0, `${tag}: zero composer/queue button overlap (${JSON.stringify(layoutCheck.overlaps)})`);
  check(layoutCheck.small.length === 0, `${tag}: phone touch targets >= 44x44px (${JSON.stringify(layoutCheck.small)})`);

  // Keyboard Tab reachability from composer into buttons
  await box.focus();
  let reachedButton = false;
  for (let i = 0; i < 12; i += 1) {
    await p.keyboard.press('Tab');
    const lbl = await p.evaluate(() => document.activeElement?.getAttribute?.('aria-label') || '');
    if (lbl === 'Stop and send now' || lbl === 'Queue message' || lbl === 'Stop generating') { reachedButton = true; break; }
  }
  check(reachedButton, `${tag}: composer buttons reachable via keyboard Tab`);

  // 5. Promote head item via Stop-then-Send -> sends new /api/chat turn!
  const postsBeforePromote = countChatPosts();
  const heldBeforePromote = await p.locator('[data-role="assistant"]', { hasText: 'Working on your synthetic request' }).count();
  await tap(p.locator('button[aria-label="Send queued message 1 now"]'));
  await p.locator('[data-role="user"]', { hasText: 'holdstream Follow-up one promote' }).first().waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForFunction(() => document.querySelectorAll('[data-queue-item]').length === 1, null, { timeout: 10000 });
  await waitForHeldCount(heldBeforePromote + 1);
  const postsAfterPromote = await waitForChatPosts(postsBeforePromote + 1);
  check(postsAfterPromote === postsBeforePromote + 1, `${tag}: Promote sends new /api/chat turn (Stop-then-Send)`);

  // 6. Direct Steer (Alt+Enter desktop / button phone) -> Stop-then-Send starts held turn 3
  const postsBeforeSteer = postsAfterPromote;
  const heldBeforeSteer = await p.locator('[data-role="assistant"]', { hasText: 'Working on your synthetic request' }).count();
  await box.fill('holdstream Direct steer prompt');
  const words = async () => p.evaluate(() => {
    const at = (label) => { const el = document.querySelector(`button[aria-label="${label}"]`); const w = el?.querySelector('span'); const r = el?.getBoundingClientRect(); return { word: w && w.offsetParent !== null ? w.textContent : '', in: !!r && r.left >= 0 && r.right <= window.innerWidth + 0.5, whole: !!el && el.scrollWidth <= el.clientWidth + 1 }; };
    return { stop: at('Stop and send now'), queue: at('Queue message'), end: at('Stop generating'), over: document.documentElement.scrollWidth > window.innerWidth + 1 };
  });
  for (const width of phone ? [320, 390] : [1280]) {
    await p.setViewportSize({ width, height: phone ? 844 : 800 });
    const said = await words();
    check(said.stop.word === 'Stop and send now' && said.queue.word === 'Queue', `${tag} ${width}: both words stand on the buttons (${JSON.stringify(said)})`);
    check(said.stop.in && said.queue.in && said.end.in && said.stop.whole && said.queue.whole && !said.over, `${tag} ${width}: and both fit, with Stop beside them`);
    // The longest words of the nine languages, in the same buttons.
    await p.evaluate(() => { for (const [l, w] of [['Stop and send now', 'Stoppen und jetzt senden'], ['Queue message', 'Einreihen']]) { const el = document.querySelector(`button[aria-label="${l}"] span`); el.dataset.was = el.textContent; el.firstChild.data = w; } });
    const long = await words();
    check(long.stop.in && long.queue.in && long.end.in && long.stop.whole && long.queue.whole && !long.over, `${tag} ${width}: German fits too (${JSON.stringify(long)})`);
    await p.evaluate(() => { for (const el of document.querySelectorAll('button span[data-was]')) { el.firstChild.data = el.dataset.was; delete el.dataset.was; } });
    await shot(p, `${tag}-words-${width}`);
  }
  if (phone) await tap(p.locator('button[aria-label="Stop and send now"]:enabled:visible'));
  else await box.press('Alt+Enter');
  await p.locator('[data-queue-status="ok"]', { hasText: 'Stopped that reply. Answering your new message.' }).waitFor({ state: 'visible', timeout: 10000 });
  await p.locator('[data-role="user"]', { hasText: 'holdstream Direct steer prompt' }).first().waitFor({ state: 'visible', timeout: 10000 });
  await waitForHeldCount(heldBeforeSteer + 1);
  const postsAfterSteer = await waitForChatPosts(postsBeforeSteer + 1);
  check(postsAfterSteer === postsBeforeSteer + 1, `${tag}: Direct steer starts new /api/chat turn`);

  // 7. Stop pauses auto-drain -> Send next drains into /api/chat
  const postsBeforeStop = countChatPosts();
  await tap(p.locator('button[aria-label="Stop generating"]:visible'));
  await p.locator('[data-queue-strip="true"]', { hasText: 'Queue paused (1)' }).waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(250);
  check(countChatPosts() === postsBeforeStop, `${tag}: Stop pauses auto-drain (0 /api/chat posts while paused)`);

  await tap(p.locator('[data-queue-strip="true"] button:has-text("Send next")'));
  await p.locator('[data-role="user"]', { hasText: 'Edited follow-up two' }).first().waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForFunction(() => document.querySelectorAll('[data-queue-item]').length === 0, null, { timeout: 10000 });
  const postsAfterSendNext = await waitForChatPosts(postsBeforeStop + 1);
  check(postsAfterSendNext === postsBeforeStop + 1, `${tag}: Send next dispatches queued prompt via /api/chat`);

  // 8. Clean completion auto-drain via /api/chat (not /hermes/)
  const chatId2 = await startHeldChat(p, tap, 'holdstream second clean turn');
  await p.locator('button[aria-label="Queue message"]:visible').waitFor({ state: 'visible', timeout: 10000 });
  await box.fill('Auto-drain item');
  await tap(p.locator('button[aria-label="Queue message"]:enabled:visible'));
  await p.waitForFunction(() => document.querySelectorAll('[data-queue-item]').length === 1, null, { timeout: 10000 });

  const postsBeforeRelease = countChatPosts();
  await fetch(`${BASE}/api/qa-release-stream`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ chatId: chatId2 }) });
  await p.locator('[data-role="user"]', { hasText: 'Auto-drain item' }).first().waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForFunction(() => document.querySelectorAll('[data-queue-item]').length === 0, null, { timeout: 10000 });
  const postsAfterRelease = await waitForChatPosts(postsBeforeRelease + 1);
  check(postsAfterRelease === postsBeforeRelease + 1, `${tag}: clean stream completion auto-drains via /api/chat`);

  await runBlockers(p, { tag, tap, phone, box, countChatPosts, waitForChatPosts, waitForHeldCount });

  // Verify direct Playwright browser request list: zero /hermes/ or /api/hermes requests on /api/chat chats!
  check(browserReqs.filter((r) => r.path.includes('/hermes/')).length === 0, `${tag}: zero /hermes/ browser requests during /api/chat flow`);
  check(browserReqs.filter((r) => r.path.includes('/api/hermes')).length === 0, `${tag}: zero /api/hermes browser requests`);
}

// web#369 round-2 blockers in a real browser: multi-line edit, Send next vs the editor, cancel, Stop then a normal send, reload.
async function runBlockers(p, { tag, tap, phone, box, countChatPosts, waitForChatPosts, waitForHeldCount }) {
  const strip = p.locator('[data-queue-strip="true"]');
  const rows = (n) => p.waitForFunction((want) => document.querySelectorAll('[data-queue-item]').length === want, n, { timeout: 10000 });
  const enqueue = async (text, n) => { await box.fill(text); await tap(p.locator('button[aria-label="Queue message"]:enabled:visible')); await rows(n); };
  await startHeldChat(p, tap, 'holdstream blocker checks');
  await p.locator('button[aria-label="Queue message"]:visible').waitFor({ state: 'visible', timeout: 10000 });
  await enqueue('Fix this:\nfoo()\nbar()', 1);
  await enqueue('Second queued message', 2);
  await enqueue('Cancel me', 3);

  // Cancel (remove) a queued message
  await tap(p.locator('button[aria-label="Remove queued message 3"]'));
  await rows(2);
  check(!(await strip.innerText()).includes('Cancel me'), `${tag}: removing a queued message cancels it`);

  const editor = p.locator('textarea[aria-label="Edit queued message 1 text"]');
  await tap(p.locator('button[aria-label="Edit queued message 1"]'));
  await editor.waitFor({ state: 'visible', timeout: 5000 });
  const lines = await editor.evaluate((el) => ({ value: el.value, height: el.getBoundingClientRect().height }));
  check(lines.value === 'Fix this:\nfoo()\nbar()' && lines.height >= 56, `${tag}: multi-line editor keeps the lines and grows (${Math.round(lines.height)}px)`);
  await editor.press('Shift+Enter');
  await editor.pressSequentially('baz()');
  check(await p.locator('button[aria-label="Edit queued message 2"]').isDisabled(), `${tag}: other rows cannot be opened over the editor`);
  await shot(p, `${tag}-multiline-edit`);

  await tap(p.locator('button[aria-label="Stop generating"]:visible'));
  await strip.getByRole('button', { name: 'Send next' }).waitFor({ state: 'visible', timeout: 10000 });
  check(await strip.getByRole('button', { name: 'Send next' }).isDisabled(), `${tag}: Send next is off while an item is being edited`);
  await tap(strip.getByRole('button', { name: 'Save' }));
  await editor.waitFor({ state: 'detached', timeout: 5000 });
  const savedText = await p.locator('[data-queue-item]').first().innerText();
  check(savedText.includes('foo()\nbar()\nbaz()'), `${tag}: saved queued message still has its line breaks`);

  // Stop, then a normal send: the paused messages stay put
  const before = countChatPosts();
  const chatId = decodeURIComponent(new URL(p.url()).hash.replace(/^#\/chat\//, ''));
  const heldBefore = await p.locator('[data-role="assistant"]', { hasText: 'Working on your synthetic request' }).count();
  await box.fill('holdstream a different question');
  await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
  await waitForChatPosts(before + 1);
  await waitForHeldCount(heldBefore + 1);
  // The stub registers the held stream one tick after its last word shows, so ask until it says it released it.
  let released = false;
  for (let i = 0; i < 100 && !released; i += 1) {
    const res = await fetch(`${BASE}/api/qa-release-stream`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ chatId }) });
    released = (await res.json()).released === true;
    if (!released) await p.waitForTimeout(50);
  }
  check(released, `${tag}: the second held reply was released`);
  await p.locator('button[aria-label="Send"]:visible').waitFor({ state: 'visible', timeout: 10000 });
  await p.waitForTimeout(600);
  check(countChatPosts() === before + 1, `${tag}: a normal send after Stop does not set paused messages going`);
  check((await strip.innerText()).includes('Queue paused (2)'), `${tag}: queue still says paused`);

  // Reload keeps the queue, paused
  await p.reload({ waitUntil: 'domcontentloaded' });
  await strip.waitFor({ state: 'visible', timeout: 15000 });
  await rows(2);
  await p.waitForTimeout(600);
  check((await strip.innerText()).includes('Queue paused (2)'), `${tag}: reload keeps both queued messages, paused`);
  check(countChatPosts() === before + 1, `${tag}: nothing sends on its own after a reload`);
  await shot(p, `${tag}-after-reload`);
  await tap(strip.getByRole('button', { name: 'Clear queue' }));
  await rows(0);
  const left = await p.evaluate(() => Object.keys(sessionStorage).filter((k) => k.startsWith('noevia:steer-queue:')).length);
  check(left === 0, `${tag}: Clear queue removes the stored copy`);
  if (!phone) {
    await startHeldChat(p, tap, 'holdstream steer shot');
    await enqueue('A queued follow-up', 1);
    await box.fill('A steering note');
    await shot(p, `${tag}-steer-ready`);
    await box.press('Alt+Enter');
    await p.locator('[data-role="user"]', { hasText: 'A steering note' }).first().waitFor({ state: 'visible', timeout: 10000 });
    await shot(p, `${tag}-steered`);
    await tap(p.locator('button[aria-label="Remove queued message 1"]'));
    await rows(0);
    // Only tidying up: the answer to the steering note is not held back, so it may have ended by itself.
    await p.locator('button[aria-label="Stop generating"]:visible').click({ timeout: 2000 }).catch(() => undefined);
  }
}

async function runOff(p, opts) {
  const tag = `${opts.hasTouch ? 'phone' : 'desktop'}-${opts.colorScheme} flag-off`;
  const tap = (loc) => (opts.hasTouch ? loc.tap() : loc.click());
  const browserReqs = [];
  p.on('request', (r) => browserReqs.push(new URL(r.url()).pathname));
  await p.emulateMedia({ colorScheme: opts.colorScheme });
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' });
  await p.locator('textarea[aria-label="Message"]:visible').waitFor({ state: 'visible', timeout: 15000 });
  await p.locator('textarea[aria-label="Message"]:visible').fill('slow reply without flag');
  let sent = false;
  for (let i = 0; i < 3 && !sent; i += 1) {
    await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
    sent = await p.locator('[data-role="user"]', { hasText: 'slow reply without flag' }).first().waitFor({ state: 'visible', timeout: 5000 }).then(() => true, () => false);
  }
  if (!sent) throw new Error(`${tag}: slow message was not sent`);
  await p.locator('button[aria-label="Stop generating"]:visible').waitFor({ state: 'visible', timeout: 10000 });

  // Blocker 2 check in real Chromium DOM
  const rowClasses = await p.locator('button[aria-label="Stop generating"]:visible').evaluate((stopBtn) => {
    const right = stopBtn.parentElement;
    const row = right?.parentElement;
    return { row: row?.className || '', left: row?.children[0]?.className || '', right: right?.className || '' };
  });
  check(rowClasses.row === 'comp-row', `${tag}: composer bottom row classes unchanged`);
  check(rowClasses.right === 'flex min-w-0 shrink items-center gap-0.5 @lg:gap-1.5', `${tag}: composer right cluster classes unchanged`);
  check(rowClasses.left === 'flex min-w-0 flex-1 flex-nowrap items-center gap-0 @lg:gap-1.5', `${tag}: composer left cluster classes unchanged`);
  await shot(p, `${tag.replace(' ', '-')}`);

  check((await p.locator('[data-queue-strip="true"]').count()) === 0, `${tag}: no queue strip`);
  check((await p.locator('button[aria-label="Queue message"]').count()) === 0, `${tag}: no Queue button`);
  check((await p.locator('button[aria-label="Stop and send now"]').count()) === 0, `${tag}: no Stop and send now button`);
  check(browserReqs.filter((u) => /^\/(api\/)?hermes(\/|$)/.test(new URL(u, 'http://x').pathname)).length === 0, `${tag}: zero /hermes requests`);
  await tap(p.locator('button[aria-label="Stop generating"]:visible'));
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) {
    console.error(`no build at ${DIST}: run npm run build first`);
    process.exit(1);
  }
  let browser;
  try {
    browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : { channel: 'chrome' });
    // Flag-OFF check on desktop & phone (light)
    for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme: 'light' }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme: 'light' }]) {
      const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_STEER_QUEUE: '' }, stdio: 'ignore' });
      const ctx = await browser.newContext(opts);
      const p = await ctx.newPage();
      try { await waitUp(); await runOff(p, opts); } finally { await ctx.close(); server.kill(); await new Promise((r) => server.once('exit', r)); }
    }
    // Flag-ON matrix: desktop & phone x light & dark
    for (const colorScheme of ['light', 'dark']) {
      for (const opts of [{ viewport: { width: 1280, height: 800 }, colorScheme }, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, colorScheme }]) {
        const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_STEER_QUEUE: '1' }, stdio: 'ignore' });
        const ctx = await browser.newContext(opts);
        const p = await ctx.newPage();
        try {
          await waitUp();
          await runOn(p, opts);
        } catch (e) {
          fail(`${opts.hasTouch ? 'phone' : 'desktop'}-${colorScheme}: ${e.stack || e.message}`);
          await shot(p, `error-${opts.hasTouch ? 'phone' : 'desktop'}-${colorScheme}`).catch(() => undefined);
        } finally {
          await ctx.close();
          server.kill();
          await new Promise((r) => server.once('exit', r));
        }
      }
    }
  } finally {
    if (browser) await browser.close().catch(() => undefined);
  }
  console.log(`PASS: v2-steer-queue (${passed} passed, ${failed} failed)`);
  process.exit(failed ? 1 : 0);
})();
