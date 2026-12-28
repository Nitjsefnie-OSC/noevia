#!/usr/bin/env node
// Playwright verification + screenshots for generative UI in chat (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md, W2–W5) at
// 1280x800 and 390x844 (touch), light and dark, on the stub with QA_GENUI=1 (the `generativeUi` switch on; qa/v2-stub-server.cjs).
//   - "/ui six": every v1 node in one card (choices, table, chart, key-value, progress, confirm), the chart's Show as table, nothing
//     sideways, every control 44 px on a phone.
//   - One frame per card: nothing inside a card paints a box of its own; choice rows are 48 px or more with thin rules and no outline.
//   - "/ui form": filled and submitted; the next user turn holds its lines, each label in quotes, and the card folds to one line; after a reload
//     it is still folded, and opens again on tap with every answer in place (W3).
//   - "/ui choices": answered with the keyboard only on desktop (Shift+Tab from the composer, Enter), by tap on a phone; the folded line has
//     no box, holds focus, and opens the card with the pick marked. Another card, never answered, folds to "Not answered".
//   - "/ui multi": ticks and one Send in the accent colour.
//   - "/ui questions": two questions, the recommended option first in each, "Something else…" opened in place, one accent Send that waits for
//     both; folded, reloaded and opened again. "/ui other": one question, answered in the person's own words.
//   - "/ui diagram", "/ui bigflow": boxes and arrows at full size inside the card. "/ui checklist": ticks stay on the device, nothing is sent.
//   - "/ui confirm-tool": the card next to a write's approval card in one reply; the approval is answered on its own, then the card;
//     the card's answer makes no /api/tool-approvals request.
//   - "/ui confirm" with the next answer refused (POST /api/qa-genui {refuseNext:'used'}): the card locks as "Not answered".
//   - With the switch off (a stub without QA_GENUI): "/ui choices" shows the fallback text, no card.
// Every wait is on an element that only appears after the change it checks. A fresh stub per viewport and switch state.
//   npm run build && QA_SHOTS=<dir> node qa/v2-genui-cards.cjs
'use strict';
const { steady } = require('./steady.cjs');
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
const shot = async (p, name, loc) => {
  if (!SHOTS) return;
  fs.mkdirSync(SHOTS, { recursive: true });
  if (loc) await loc.scrollIntoViewIfNeeded().catch(() => undefined);
  await p.screenshot({ path: path.join(SHOTS, `${name}.png`) });
  console.log(`SHOT: ${name}.png`);
};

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

/** The app follows its own saved theme, not the browser's: without this every "light" picture was a dark one. */
async function setTheme(p, theme) {
  await p.evaluate((v) => localStorage.setItem('noevia.v2.theme', JSON.stringify(v)), theme);
  await p.reload();
  await p.locator('textarea[aria-label="Message"]:visible').waitFor({ state: 'visible', timeout: 15000 });
  check(await p.evaluate(() => document.documentElement.dataset.theme) === theme, `${theme}: the app shows its ${theme} theme`);
}

const CARD = '[data-genui^="ui_"]';
const FOLD = `${CARD} [data-genui-fold]`;
const STATUS = `${CARD} [data-genui-status]`;

/** A new chat, in Chat mode. */
async function newChat(p) {
  await p.goto(`${BASE}/ui-v2.html#/chat`);
  await p.reload({ waitUntil: 'domcontentloaded' }); // a hash-only goto keeps the old page; a fresh composer takes the text
  await p.locator('textarea[aria-label="Message"]:visible').waitFor({ state: 'visible', timeout: 15000 });
}

// Send and wait for the message to show as sent: a fresh phone page can swallow the first tap while it settles (qa/v2-web-source-links-307.cjs).
async function send(p, tap, text, until, { open = false } = {}) {
  await p.locator('textarea[aria-label="Message"]:visible').fill(text);
  const before = await p.locator('[data-role="user"]').count();
  let sent = false;
  for (let i = 0; i < 3 && !sent; i++) {
    await tap(p.locator('button[aria-label="Send"]:not([disabled]):visible'));
    sent = await p.waitForFunction((n) => document.querySelectorAll('[data-role="user"]').length > n, before, { timeout: 5000 }).then(() => true, () => false);
  }
  if (!sent) throw new Error(`"${text}" was not sent`);
  await p.locator(until).last().waitFor({ state: 'visible', timeout: 15000 });
  if (!open) await p.locator('button[aria-label="Send"]').waitFor({ state: 'visible', timeout: 15000 }); // an open reply keeps Stop

}

/** Controls in the card shorter than 44 px (a checkbox counts by its label). */
const smallTargets = (card) => card.evaluate((root) => [...root.querySelectorAll('button, select, input, textarea')].filter((e) => !e.disabled).map((e) => {
  const box = (e.type === 'checkbox' || e.type === 'radio' ? e.closest('label') || e : e).getBoundingClientRect();
  return { name: (e.textContent || e.getAttribute('aria-label') || e.id || e.type).trim().slice(0, 30), h: Math.round(box.height) };
}).filter((x) => x.h < 44));
/** What paints a box inside the card's one frame: any element with a background, a shadow or a full outline that is not part of a control. The first
 *  one found is the frame itself (document order), and there must be one. */
const innerBoxes = (card) => card.evaluate((root) => {
  const shown = (c) => c && c !== 'transparent' && !/rgba?\([^)]*,\s*0\)$|\/ 0\)$/.test(c);
  const all = [root, ...root.querySelectorAll('*')].filter((e) => e instanceof HTMLElement && e.offsetWidth > 40 && e.offsetHeight > 24 && !e.closest('button, label, select, input, textarea')); // a row under the mouse is lit: a control, not a box
  const boxes = all.filter((e) => { const s = getComputedStyle(e); return shown(s.backgroundColor) || s.boxShadow.replace(/rgba\(0, 0, 0, 0\) 0px 0px 0px 0px,? ?/g, '') !== 'none' && s.boxShadow.replace(/rgba\(0, 0, 0, 0\) 0px 0px 0px 0px,? ?/g, '') !== '' || ['Top', 'Right', 'Bottom', 'Left'].every((k) => parseFloat(s[`border${k}Width`]) > 0); });
  return (boxes.length ? boxes.slice(1) : [root]).map((e) => `${e.tagName}.${String(e.className).slice(0, 40)}`);
});
/** The choice rows: height, whether anything outlines the row, and the rule above every row but the first. */
const choiceRows = (card) => card.evaluate((root) => [...root.querySelectorAll('fieldset button[aria-pressed], fieldset label')].map((e) => {
  const inner = e.lastElementChild; const s = getComputedStyle(e);
  return { h: Math.round(e.getBoundingClientRect().height), outline: /(?:^|,)[^,]*\b(?:[1-9]\d*)px(?!.*rgba\(0, 0, 0, 0\))/.test(s.boxShadow === 'none' ? '' : s.boxShadow.replace(/rgba\(0, 0, 0, 0\) 0px 0px 0px 0px,? ?/g, '')), rule: parseFloat(getComputedStyle(inner).borderTopWidth) };
}));
/** The folded line, opened: checks it was one quiet line with no box, then that a tap brings the locked card back. */
async function checkFold(p, tap, tag, name, text) {
  const line = p.locator(FOLD).last();
  await line.waitFor({ timeout: 10000 });
  const look = await line.evaluate((e) => { const s = getComputedStyle(e); const r = e.getBoundingClientRect(); return { h: Math.round(r.height), bg: s.backgroundColor, border: parseFloat(s.borderTopWidth), cut: e.scrollWidth > e.clientWidth + 1, open: e.getAttribute('aria-expanded'), rest: e.parentElement.children.length }; });
  check(/, 0\)$|transparent/.test(look.bg) && look.border === 0 && look.h >= 44 && look.h <= 52 && !look.cut && look.open === 'false' && look.rest === 1, `${tag}: the ${name} card is one quiet line with no box (${JSON.stringify(look)})`);
  check((await line.innerText()).trim() === text, `${tag}: it reads "${text}" (${JSON.stringify((await line.innerText()).trim())})`);
}
async function openFold(p, tap) {
  const line = p.locator(FOLD).last();
  await tap(line);
  await p.locator(`${FOLD}[aria-expanded="true"]`).last().waitFor({ timeout: 5000 });
  await line.evaluate((e) => Promise.all(e.getAnimations({ subtree: true }).map((a) => a.finished.catch(() => undefined)))); // the arrow has turned
}
const noSideways = (p) => p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);

async function runOn(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = async (loc) => { await loc.evaluate((e) => e.scrollIntoView({ block: 'nearest' })); return phone ? loc.tap() : loc.click(); }; // out from under the message box first, as a person does
  const approvalCalls = [];
  p.on('request', (r) => { if (r.url().includes('/api/tool-approvals/') && r.method() === 'POST') approvalCalls.push(r.url()); });
  p.on('pageerror', (e) => fail(`${tag}: page error: ${e.message}`));
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  await setTheme(p, opts.colorScheme);

  // Every v1 node.
  await newChat(p);
  await send(p, tap, '/ui six', CARD);
  const six = p.locator(CARD).last();
  check(await six.locator('fieldset legend', { hasText: 'Which KV layout should I test first?' }).count() === 1, `${tag}: choices with its prompt`);
  check(await six.locator('[role="region"][aria-label="GPU memory"] th[scope="col"]').count() === 3, `${tag}: table region with 3 column headers`);
  check(await six.locator('svg[role="img"]').count() === 1, `${tag}: chart drawn with a text name`);
  check(await six.locator('dl').first().locator('dt').count() === 4, `${tag}: key-value list`);
  check(await six.locator('li[aria-current="step"]').count() === 1, `${tag}: progress with the current step`);
  check(await six.locator('[data-testid="genui-confirm"]').count() === 1, `${tag}: confirm card`);
  check(await six.locator('a').count() === 0, `${tag}: no link anywhere in the card (addresses stay text)`);
  check(!(await six.innerText()).includes('Preview'), `${tag}: no Preview badge with the switch on`);
  check(await noSideways(p), `${tag}: the page does not scroll sideways with the card`);
  if (phone) { const small = await smallTargets(six); check(small.length === 0, `${tag}: every control in the card is 44 px or more (${JSON.stringify(small)})`); }
  if (phone) {
    const stacked = await six.locator('dl').first().evaluate((dl) => { const dt = dl.querySelector('dt').getBoundingClientRect(); const dd = dl.querySelector('dd').getBoundingClientRect(); return dd.top >= dt.bottom - 1; });
    check(stacked, `${tag}: key-value rows stack at 390 px`);
  }
  await shot(p, `genui-six-top-${tag}`, six.locator('fieldset').first());
  await shot(p, `genui-six-chart-${tag}`, six.locator('svg[role="img"]'));
  { const boxes = await innerBoxes(six); check(boxes.length === 0, `${tag}: one frame, no box inside the card (${JSON.stringify(boxes)})`); }
  { const rows = await choiceRows(six); check(rows.length === 3 && rows.every((x) => x.h >= 48 && !x.outline) && rows.every((x, i) => (i === 0 ? x.rule === 0 : x.rule === 1)), `${tag}: choice rows of 48 px or more, thin rules between, no outline (${JSON.stringify(rows)})`); }
  await tap(six.getByRole('button', { name: 'Show as table' }));
  await six.getByRole('button', { name: 'Hide table' }).waitFor({ timeout: 5000 });
  check(await six.locator('figure table tbody tr').count() === 5, `${tag}: Show as table lists the 5 chart points`);
  await shot(p, `genui-six-chart-table-${tag}`, six.locator('figure table'));
  await shot(p, `genui-six-keyvalue-${tag}`, six.locator('dl').first());
  await shot(p, `genui-six-confirm-${tag}`, six.locator('[data-testid="genui-confirm"]'));

  // A form, answered, then reloaded.
  await newChat(p);
  await send(p, tap, '/ui form', CARD);
  const form = p.locator(CARD).last();
  check((await form.innerText()).includes("Don't enter passwords or keys here."), `${tag}: the form's fixed note`);
  if (phone) { const small = await smallTargets(form); check(small.length === 0, `${tag}: every form control is 44 px or more (${JSON.stringify(small)})`); }
  await shot(p, `genui-form-${tag}`, form);
  await form.getByLabel('Run name').fill('Night run');
  await form.getByLabel('Context (K tokens)').fill('32');
  await form.getByLabel('Model').selectOption('f');
  await tap(form.getByLabel('Keep KV in f16'));
  await tap(form.getByRole('button', { name: 'Start run' }));
  await p.locator('[data-role="user"]', { hasText: '“Run name”: Night run' }).waitFor({ timeout: 10000 });
  await p.locator(STATUS, { hasText: 'You answered Night run' }).last().waitFor({ timeout: 10000 });
  await checkFold(p, tap, tag, 'answered form', 'You answered Night run · 32 · Synthetic-Flash · Keep KV in f16');
  check(await p.evaluate(() => document.activeElement?.hasAttribute('data-genui-fold')), `${tag}: focus moved to the folded line`);
  await p.locator('[data-role="assistant"]', { hasText: 'Thanks, I have your answer (submit).' }).waitFor({ timeout: 15000 });
  await shot(p, `genui-form-answered-${tag}`, form);
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  await savedTranscript(p, 'Thanks, I have your answer (submit).'); // the transcript save after the reply
  await p.reload();
  await p.locator(STATUS, { hasText: 'You answered Night run' }).last().waitFor({ timeout: 15000 });
  check(await p.evaluate(() => !document.activeElement?.hasAttribute('data-genui-fold')), `${tag}: a reload does not move focus to the card`);
  await shot(p, `genui-form-reloaded-${tag}`, p.locator(CARD).last());
  await openFold(p, tap);
  const back = p.locator(CARD).last();
  check(await back.locator('input:disabled').count() === 3 && await back.locator('input:enabled, select:enabled').count() === 0 && await back.getByLabel('Run name').inputValue() === 'Night run', `${tag}: after a reload it opens on tap, locked, with what was sent`);
  await shot(p, `genui-form-opened-${tag}`, back);

  // Choices: keyboard only on desktop, a tap on a phone.
  await newChat(p);
  await send(p, tap, '/ui choices', CARD);
  const choices = p.locator(CARD).last();
  if (!phone) {
    await p.locator('textarea[aria-label="Message"]:visible').focus();
    let reached = false;
    for (let i = 0; i < 40 && !reached; i++) {
      await p.keyboard.press('Shift+Tab');
      reached = await p.evaluate(() => document.activeElement?.textContent?.includes('Spill to RAM') === true);
    }
    check(reached, `${tag}: Shift+Tab from the composer reaches the option`);
    await p.keyboard.press('Enter');
  } else {
    await tap(choices.getByRole('button', { name: /Spill to RAM/ }));
  }
  await p.locator('[data-role="user"] .msg-u', { hasText: /^\s*Spill to RAM\s*$/ }).waitFor({ timeout: 10000 });
  await p.locator(STATUS, { hasText: 'You picked Spill to RAM' }).waitFor({ timeout: 10000 });
  await checkFold(p, tap, tag, 'answered choices', 'You picked Spill to RAM');
  await p.locator('[data-role="assistant"]', { hasText: 'Thanks, I have your answer (choice).' }).waitFor({ timeout: 15000 });
  await shot(p, `genui-choices-answered-${tag}`, choices);
  if (phone) await openFold(p, tap); else { await choices.locator('[data-genui-fold]').focus(); await p.keyboard.press('Enter'); }
  await choices.locator('[data-genui-fold][aria-expanded="true"]').waitFor({ timeout: 5000 });
  check(await choices.locator('fieldset button:enabled').count() === 0 && await choices.locator('fieldset button').count() === 3, `${tag}: the opened card is locked`);
  check((await choices.locator('fieldset button[aria-pressed="true"]').allInnerTexts()).join('|').startsWith('Spill to RAM'), `${tag}: the pick is marked, and only it`);
  await shot(p, `genui-choices-opened-${tag}`, choices);

  // Several answers, one Send in the accent colour.
  await newChat(p);
  await send(p, tap, '/ui multi', CARD);
  const multi = p.locator(CARD).last();
  const run = multi.getByRole('button', { name: 'Run these' });
  check(await run.isDisabled(), `${tag}: nothing to send before a tick`);
  await tap(multi.locator('label', { hasText: 'Speed' }));
  await tap(multi.locator('label', { hasText: 'Accuracy' }));
  const accent = await run.evaluate((e) => { const probe = document.createElement('i'); probe.style.color = 'var(--accent)'; document.body.append(probe); const want = getComputedStyle(probe).color; probe.remove(); return getComputedStyle(e).backgroundColor === want; });
  check(accent, `${tag}: the shared Send is in the accent colour`);
  await shot(p, `genui-multi-${tag}`, multi);
  // High contrast drops the fill behind the tick: the tick must still show.
  await p.emulateMedia({ forcedColors: 'active' });
  const ticks = await multi.evaluate((root) => {
    const probe = document.createElement('i'); probe.style.cssText = 'background:Canvas;color:CanvasText'; document.body.append(probe);
    const canvas = getComputedStyle(probe).backgroundColor; const ink = getComputedStyle(probe).color; probe.remove();
    return [...root.querySelectorAll('input:checked + svg')].map((v) => { const c = getComputedStyle(v); return c.color === ink && c.color !== canvas && c.opacity === '1'; });
  });
  check(ticks.length === 2 && ticks.every(Boolean), `${tag}: a ticked box shows its tick in high contrast (${JSON.stringify(ticks)})`);
  await shot(p, `genui-multi-forced-${tag}`, multi);
  await p.emulateMedia({ forcedColors: 'none' });
  await tap(run);
  await p.locator(STATUS, { hasText: 'You picked Speed · Accuracy' }).waitFor({ timeout: 10000 });

  // Two questions, one Send.
  await newChat(p);
  await send(p, tap, '/ui questions', CARD);
  const ask = p.locator(CARD).last();
  const rowsOf = async (i) => (await ask.locator('fieldset').nth(i).locator('label, button').allInnerTexts()).map((x) => x.replace(/\s+/g, ' ').trim());
  check((await rowsOf(0)).join('|') === 'Print Recommended|Digital|Something else…', `${tag}: the recommended option is first, with one quiet word; own answer last (${JSON.stringify(await rowsOf(0))})`);
  check(await ask.locator('input[type="radio"]').count() === 6 && await ask.locator('fieldset button').count() === 0, `${tag}: with several questions a pick only marks`);
  const both = ask.getByRole('button', { name: 'Send' });
  check(await both.count() === 1 && await both.isDisabled(), `${tag}: one Send, off until both are answered`);
  await shot(p, `genui-questions-${tag}`, ask);
  if (phone) await tap(ask.locator('label', { hasText: 'Print' }));
  else { await ask.locator('input[type="radio"]').first().focus(); await p.keyboard.press('Space'); }
  await tap(ask.locator('fieldset').nth(1).locator('label', { hasText: 'Something else…' }));
  const mine = ask.getByLabel('Your own answer: How many copies?');
  await mine.waitFor({ timeout: 5000 });
  check(await mine.evaluate((e) => document.activeElement === e), `${tag}: the field opens in place with focus in it`);
  check(await both.isDisabled(), `${tag}: a blank own answer cannot be sent`);
  await mine.fill('75 copies');
  if (phone) { const small = await smallTargets(ask); check(small.length === 0, `${tag}: every control is 44 px or more, a mark by its row (${JSON.stringify(small)})`); }
  check((await choiceRows(ask)).every((x) => x.h >= 44), `${tag}: every row is 44 px or more`);
  { const boxes = await innerBoxes(ask); check(boxes.length === 0, `${tag}: two questions, still one frame (${JSON.stringify(boxes)})`); }
  check(await noSideways(p), `${tag}: nothing sideways with two questions`);
  await shot(p, `genui-questions-filled-${tag}`, both);
  await tap(both);
  await p.locator(STATUS, { hasText: 'You picked Print · 75 copies' }).waitFor({ timeout: 10000 });
  await checkFold(p, tap, tag, 'two-question', 'You picked Print · 75 copies');
  await p.locator('[data-role="assistant"]', { hasText: 'Thanks, I have your answer (choices).' }).waitFor({ timeout: 15000 });
  await shot(p, `genui-questions-answered-${tag}`, ask);
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  await savedTranscript(p, 'Thanks, I have your answer (choices).');
  await p.reload();
  await p.locator(STATUS, { hasText: 'You picked Print · 75 copies' }).waitFor({ timeout: 15000 });
  await openFold(p, tap);
  check(await p.locator(CARD).last().locator('input:enabled').count() === 0 && (await p.locator(CARD).last().locator('[data-genui-other]').last().innerText()).endsWith('75 copies'), `${tag}: after a reload it opens locked with both answers`);
  await shot(p, `genui-questions-opened-${tag}`, p.locator(CARD).last());

  // One question, answered in the person's own words.
  await newChat(p);
  await send(p, tap, '/ui other', CARD);
  const other = p.locator(CARD).last();
  await shot(p, `genui-other-${tag}`, other);
  await tap(other.getByRole('button', { name: 'Something else…' }));
  const word = other.getByLabel('Your own answer: What goes on the cover?');
  await word.waitFor({ timeout: 5000 });
  await word.fill('A map of the coast');
  await shot(p, `genui-other-open-${tag}`, other);
  if (phone) await tap(other.getByRole('button', { name: 'Send' })); else await p.keyboard.press('Enter');
  await p.locator(STATUS, { hasText: 'You picked A map of the coast' }).waitFor({ timeout: 10000 });

  // Diagrams: drawn for the card's width, never scaled down, never sideways, nothing cut.
  for (const kind of ['diagram', 'bigflow']) {
    await newChat(p);
    await send(p, tap, `/ui ${kind}`, CARD);
    const drawn = p.locator(CARD).last();
    const flow = await drawn.locator('svg[data-genui-flow]').evaluate((svg) => {
      const frame = svg.parentElement; const r = svg.getBoundingClientRect();
      const text = [...svg.querySelectorAll('text')].map((x) => x.getBoundingClientRect());
      return { scale: r.width / svg.viewBox.baseVal.width, spare: frame.clientWidth - r.width, sideways: frame.scrollWidth > frame.clientWidth, cut: text.some((x) => x.left < r.left - 1 || x.right > r.right + 1 || x.top < r.top - 1 || x.bottom > r.bottom + 1), boxes: svg.querySelectorAll('rect[rx]').length, arrows: svg.querySelectorAll('path[marker-end]').length };
    });
    check(Math.abs(flow.scale - 1) < 0.01 && flow.spare >= 0 && !flow.sideways && !flow.cut, `${tag}: the ${kind} is drawn at full size inside its card (${JSON.stringify(flow)})`);
    check(flow.boxes === (kind === 'diagram' ? 6 : 8) && flow.arrows === (kind === 'diagram' ? 6 : 11) && await drawn.locator('ul.sr-only li').count() === flow.arrows, `${tag}: every box and arrow of the ${kind}, and the arrows in words`);
    { const over = await drawn.locator('svg[data-genui-flow]').evaluate((svg) => [...svg.querySelectorAll('g')].filter((g) => g.querySelector('rect[rx]')).some((g) => { const b = g.querySelector('rect').getBoundingClientRect(); return [...g.querySelectorAll('text')].some((x) => { const r = x.getBoundingClientRect(); return r.left < b.left || r.right > b.right; }); })); check(!over, `${tag}: every label of the ${kind} stays in its box`); }
    check(await noSideways(p), `${tag}: nothing sideways with the ${kind}`);
    await shot(p, `genui-${kind}-${tag}`, drawn);
  }
  // A checklist: ticks at once, sends nothing, keeps its ticks over a reload, and is never "Not answered".
  await newChat(p);
  await send(p, tap, '/ui checklist', CARD);
  const list = p.locator(CARD).last();
  { const said = await p.locator('[data-role="user"] .msg-u').last().evaluate((e) => { const s = getComputedStyle(e); return { lines: Math.round((e.clientHeight - parseFloat(s.paddingTop) - parseFloat(s.paddingBottom)) / parseFloat(s.lineHeight)), share: e.getBoundingClientRect().width / e.closest('[data-role="user"]').parentElement.getBoundingClientRect().width }; }); check(said.lines === 1 && said.share <= 0.81, `${tag}: a short message of one's own stays on one line (${JSON.stringify(said)})`); }
  await tap(list.locator('label', { hasText: 'Map' }));
  check(await list.locator('input:checked').count() === 2, `${tag}: a row is ticked on tap`);
  if (phone) { const small = await smallTargets(list); check(small.length === 0, `${tag}: every row to tick is 44 px or more (${JSON.stringify(small)})`); }
  await shot(p, `genui-checklist-${tag}`, list);
  await send(p, tap, 'Thanks for the list', '[data-role="user"]:has-text("Thanks for the list")');
  check(await list.locator(STATUS).count() === 0 && await list.locator(FOLD).count() === 0, `${tag}: the list is not a question nobody answered`);
  await p.waitForFunction(() => /^#\/chat\/./.test(window.location.hash), null, { timeout: 10000 });
  await p.waitForTimeout(500);
  await p.reload();
  await p.locator(CARD).last().waitFor({ timeout: 15000 });
  check(await p.locator(CARD).last().locator('input:checked').count() === 2, `${tag}: the ticks are still there after a reload`);

  // Never answered: the person writes something else.
  await newChat(p);
  await send(p, tap, '/ui choices', CARD);
  await shot(p, `genui-choices-${tag}`, p.locator(CARD).last());
  await send(p, tap, 'Something else first', `${STATUS}:has-text("Not answered")`);
  await checkFold(p, tap, tag, 'unanswered', 'Not answered');
  await shot(p, `genui-choices-unanswered-${tag}`, p.locator(CARD).last());

  // The card next to a write's approval card.
  await newChat(p);
  await send(p, tap, '/ui confirm-tool', `${CARD} [data-testid="genui-confirm"]`, { open: true });
  const confirm = p.locator(CARD).last();
  await p.getByRole('button', { name: 'Approve', exact: true }).last().waitFor({ timeout: 10000 });
  check(await confirm.locator('.bg-brand').count() === 0 && !/Approve|Allow|Deny/.test(await confirm.innerText()), `${tag}: the card has no brand button and no approval words`);
  { const boxes = await innerBoxes(confirm); check(boxes.length === 0, `${tag}: the question has no box inside its card (${JSON.stringify(boxes)})`); }
  { const yesNo = await confirm.locator('[data-testid="genui-confirm"] button').evaluateAll((list) => list.map((e) => { const r = e.getBoundingClientRect(); return { top: Math.round(r.top), w: Math.round(r.width), bg: getComputedStyle(e).backgroundColor }; }));
    const card = await confirm.locator('[data-testid="genui-confirm"]').evaluate((e) => Math.round(e.getBoundingClientRect().width));
    check(yesNo.length === 2 && yesNo[1].top > yesNo[0].top && yesNo.every((b) => b.w >= card && /, 0\)$|transparent/.test(b.bg)), `${tag}: yes and no are full-width rows, one under the other, never the approval's filled buttons (${JSON.stringify(yesNo)})`); }
  { const amber = await confirm.evaluate((root) => { const probe = document.createElement('i'); probe.style.color = 'var(--warning)'; document.body.append(probe); const w = getComputedStyle(probe).color; probe.remove(); return [...root.querySelectorAll('*')].filter((e) => { const s = getComputedStyle(e); return s.color === w || s.backgroundColor === w; }).length; }); check(amber === 0 && await confirm.locator('svg').count() === 0, `${tag}: no amber and no icon on the question`); }
  { const note = confirm.locator('[data-genui-note]'); check(/^Answer the approval first\. Answering doesn't give the assistant permission/.test((await note.innerText()).trim()) && await note.getAttribute('role') === 'status', `${tag}: while the approval waits, the question says why it is locked`); }
  check(await confirm.getByRole('button', { name: 'Go ahead' }).isDisabled(), `${tag}: the card waits while its reply is open`);
  await shot(p, `genui-confirm-with-approval-${tag}`, confirm);
  // On a phone the request may stand out of view: its beginning and its end before him, then it can be allowed.
  for (const mark of ['[data-request-start]', '[data-request-end]']) { await p.locator(`[data-approval="open"] ${mark}`).last().evaluate((e) => e.scrollIntoView({ block: 'center' })); await p.waitForTimeout(500); }
  await tap(await steady(p.getByRole('button', { name: 'Approve', exact: true }).last()));
  await confirm.locator('button:enabled', { hasText: 'Go ahead' }).waitFor({ timeout: 10000 });
  check((await confirm.innerText()).includes("Answering doesn't give the assistant permission to do anything."), `${tag}: the one line that says answering gives no permission`);
  const approvalsBefore = approvalCalls.length;
  await tap(confirm.getByRole('button', { name: 'Go ahead' }));
  await p.locator(STATUS, { hasText: 'You answered Go ahead' }).waitFor({ timeout: 10000 });
  await p.locator('[data-role="user"]', { hasText: 'Go ahead' }).waitFor({ timeout: 10000 });
  check(approvalCalls.length === approvalsBefore, `${tag}: answering the card made no /api/tool-approvals request`);
  await shot(p, `genui-confirm-answered-${tag}`, confirm);

  // A refused answer locks the card as "Not answered".
  await newChat(p);
  await send(p, tap, '/ui confirm', CARD);
  await fetch(`${BASE}/api/qa-genui`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ refuseNext: 'used' }) });
  await tap(p.locator(CARD).last().getByRole('button', { name: 'Not now' }));
  await p.locator(STATUS, { hasText: 'Not answered' }).waitFor({ timeout: 10000 });
  check(await p.locator('[data-role="user"]', { hasText: 'Not now' }).count() === 0, `${tag}: a refused answer leaves no user turn`);
  await shot(p, `genui-confirm-refused-${tag}`, p.locator(CARD).last());
  const got = await (await fetch(`${BASE}/api/qa-genui`)).json();
  check(got.answers.length === 6 && got.answers.every((a) => a.uiAnswer && /^ui_/.test(a.uiAnswer.uiId)), `${tag}: the stub received 6 answers with uiAnswer (${got.answers.length})`);
}

async function runOff(p, opts) {
  const tag = `${opts.colorScheme}-${opts.viewport.width}`;
  const phone = !!opts.hasTouch;
  const tap = async (loc) => { await loc.evaluate((e) => e.scrollIntoView({ block: 'nearest' })); return phone ? loc.tap() : loc.click(); }; // out from under the message box first, as a person does
  await p.goto(`${BASE}/ui-v2.html`);
  await signIn(p, 'qa-v2');
  await setTheme(p, opts.colorScheme);
  await newChat(p);
  await send(p, tap, '/ui choices', '[data-genui="fallback"]');
  const fb = p.locator('[data-genui="fallback"]').last();
  check((await fb.innerText()).includes('1. f16 on card 2'), `${tag} switch off: the fallback text shows`);
  check(await p.locator(CARD).count() === 0, `${tag} switch off: no card`);
  await shot(p, `genui-switch-off-${tag}`, fb);
}

/** The real condition behind a fixed wait after a reply: the stub holds the chat's saved transcript with `needle` in an assistant entry
 *  (GET /api/chats/<id>/history, what a reload reads back). Polls every 50 ms for at most `timeoutMs` and then goes on either way, so a
 *  condition that never shows costs the wait but cannot fail a run by itself; a save that lands at once costs about nothing. */
async function savedTranscript(p, needle, { hash, timeoutMs = 15000 } = {}) {
  const at = hash ?? (await p.evaluate(() => window.location.hash));
  const id = (/^#\/chat\/([^/?]+)/.exec(at) || [])[1];
  const until = Date.now() + timeoutMs;
  while (id && Date.now() < until) {
    try {
      const r = await p.request.get(`${BASE}/api/chats/${encodeURIComponent(id)}/history`);
      const h = r.ok() ? (await r.json()).history : [];
      if (Array.isArray(h) && h.some((m) => m && m.role === 'assistant' && typeof m.content === 'string' && m.content.includes(needle))) return true;
    } catch {}
    await new Promise((r) => setTimeout(r, 50));
  }
  return false;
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
        for (const on of [true, false]) {
          const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_GENUI: on ? '1' : '' }, stdio: 'ignore' });
          const ctx = await browser.newContext(opts);
          const p = await ctx.newPage();
          try {
            await waitUp();
            await (on ? runOn : runOff)(p, opts);
          } catch (e) {
            fail(`${colorScheme}-${opts.viewport.width}${on ? '' : ' off'}: ${e.stack || e.message}`);
            await shot(p, `genui-error-${colorScheme}-${opts.viewport.width}${on ? '' : '-off'}`).catch(() => undefined);
            console.log(`PAGE TEXT: ${(await p.evaluate(() => document.body.innerText).catch(() => '')).slice(0, 1500).replace(/\s+/g, ' ')}`);
          } finally {
            await ctx.close();
            server.kill();
            await new Promise((r) => server.once('exit', r));
          }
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
