#!/usr/bin/env node
// Browser check and screenshots of the Agents tab as a chat with Novie (#/agents, switch `novieTab`), on the stub server's made-up door, with a real passkey
// ceremony (Chrome's virtual authenticator holding the door's made-up key).
// - locked with one button, the sentence about the finger once; hello; a plain chat; small talk stays talk
// - her question: whole command, "Allow once" only after its end was in view and with a touch of its own, "Deny" without one, the time that runs out
// - Stop, asleep, not reachable, his words back in the box; a reload in mid-answer finds the answer again, and so does a connection that comes back
// - what he writes while she answers: it waits, and can be taken back
// - her question while he reads further up
// - without the switch nothing of it: no name, no request. No word of a chat in the browser's stores, no request elsewhere, no script of hers
'use strict';
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { spawn } = require('node:child_process');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(__dirname, '..', '..', 'reports', 'novie-tab'));
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core');
const SIZES = [
  { name: '1280x720', width: 1280, height: 720 }, { name: '1440x900', width: 1440, height: 900 },
  { name: '390x844', width: 390, height: 844, phone: true }, { name: '568x320', width: 568, height: 320, phone: true },
  { name: '820x1180', width: 820, height: 1180, touch: true },
  // Only when it is asked for by name (QA_SIZE).
  { name: '393x852', width: 393, height: 852, phone: true, asked: true },
];
const WORD = 'MARKERword';
let failed = 0, passed = 0;
const check = (ok, what, seen) => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${what}${ok || seen === undefined ? '' : ` ${JSON.stringify(seen)}`}`); };

async function stub(on) {
  const port = await new Promise((r) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => r(p)); }); });
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', QA_WORKSPACES: 'novies-place', QA_NOVIE_TAB: on ? '1' : '' }, stdio: 'ignore' });
  const base = `http://localhost:${port}`;
  for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 100)); }
  throw new Error('stub server did not start');
}
const door = async (base, set) => (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set }) })).json();

async function signIn(page) {
  await page.locator('.slim-menu, textarea, input[autocomplete^="username"], [data-novie-tab], button:has-text("Use a password instead")').first().waitFor({ timeout: 30000 });
  if (await page.locator('.slim-menu, textarea, [data-novie-tab]').count()) return;
  const use = page.getByRole('button', { name: 'Use a password instead' });
  if (await use.count()) await use.click();
  await page.locator('input[autocomplete^="username"]').fill('qa-v2');
  await page.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
  await page.locator('button[type=submit]').click();
  await page.waitForTimeout(800);
  const later = page.getByRole('button', { name: 'Set up later' });
  if (await later.count()) await later.click();
}

/** His passkey in this browser, or none. */
async function passkey(ctx, page, base) {
  const { key } = await door(base);
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 } });
}

const layout = (page) => page.evaluate(() => {
  const root = document.querySelector('.nt');
  const small = [...root.querySelectorAll('button, textarea')].filter((b) => b.getClientRects().length).map((b) => { const r = b.getBoundingClientRect(); return { what: b.getAttribute('aria-label') || b.textContent.trim().slice(0, 30), w: Math.round(r.width), h: Math.round(r.height) }; });
  const inside = [...root.querySelectorAll('button, textarea, pre, p, .msg-u')].filter((b) => b.getClientRects().length).every((b) => { const r = b.getBoundingClientRect(); return r.left >= -1 && r.right <= innerWidth + 1; });
  // Two lines of his, and what is said about them stands below.
  const lies = [...root.querySelectorAll('.nt-queue li')].filter((li) => li.children[0].getBoundingClientRect().bottom > li.children[1].getBoundingClientRect().top + 0.5).length;
  return { lies, over: document.documentElement.scrollWidth - document.documentElement.clientWidth, inside, small, unnamed: [...root.querySelectorAll('button, textarea')].filter((b) => !(b.getAttribute('aria-label') || b.textContent.trim())).length };
});

async function walk(browser, size, scheme) {
  const at = `${size.name}/${scheme}`;
  const { child, base } = await stub(true);
  const ctx = await browser.newContext({ viewport: { width: size.width, height: size.height }, colorScheme: scheme, isMobile: !!size.phone, hasTouch: !!(size.phone || size.touch), reducedMotion: 'reduce' });
  try {
    // This script presses the button. What the page asks by itself has a script of its own (v2-novie-home.cjs).
    await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; });
    await ctx.addInitScript((s) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(s)); } catch { /* none */ } }, scheme);
    const page = await ctx.newPage();
    const wrong = [];
    page.on('pageerror', (e) => wrong.push(String(e)));
    page.on('console', (m) => { if ((m.type() === 'error' && !/^Failed to load resource/.test(m.text())) || m.text().includes(WORD)) wrong.push(m.text()); });
    page.on('request', (r) => { if (!r.url().startsWith(base) && !/^(data|blob):/.test(r.url())) wrong.push(`elsewhere: ${r.url()}`); });
    const fits = async (what) => {
      const l = await layout(page);
      check(l.lies === 0, `${at}: ${what}: nothing lies over his words`);
      check(l.over <= 1 && l.inside, `${at}: ${what}: nothing sticks out`, l);
      check(l.unnamed === 0, `${at}: ${what}: every button has a name`);
      if (size.phone || size.touch) check(l.small.every((b) => b.h >= 44 && b.w >= 44), `${at}: ${what}: big enough for a thumb`, l.small.filter((b) => b.h < 44 || b.w < 44));
    };
    const shot = (name) => page.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-${name}.png`) });
    const box = page.locator('[data-novie-box]');
    const say = async (text) => { await box.fill(text); if (size.phone || size.touch) await page.locator('[data-novie-send]').tap(); else await box.press('Enter'); };
    const answered = (n) => page.waitForFunction((k) => document.querySelectorAll('[data-novie-said]').length >= k && !document.querySelector('[data-novie-live]'), n, { timeout: 20000 });

    await page.goto(`${base}/#/agents`);
    await signIn(page);
    if (!page.url().endsWith('#/agents')) await page.goto(`${base}/#/agents`);
    await page.locator('[data-novie-tab="locked"]').waitFor({ timeout: 20000 });
    await page.waitForTimeout(400);
    check(await page.locator('.nt-middle button').count() === 1 && await page.locator('.nt-stop button').count() === 1, `${at}: locked: one button, and below it what stops the old tasks`);
    check(await page.locator('[data-novie-first]').isVisible(), `${at}: the sentence about the finger, before the first use`);
    if (!size.touch) check(/Novie/.test(await page.locator(size.phone ? '[data-phone-tab="agent"]' : '.slim-item').first().innerText()), `${at}: the tab is called Novie`);
    check(await page.locator('.second-menu, main [data-menu-button]').count() === 0, `${at}: locked: no menu`);
    await fits('locked');
    await shot('1-locked');
    // Without a passkey on this device: still locked, in words.
    await passkey(ctx, page, base);
    await page.locator('[data-novie-unlock]').click();
    await page.locator('[data-novie-hello]').waitFor({ timeout: 15000 });
    const cookies = (await ctx.cookies(`${base}/api/novie-tab/status`)).filter((c) => c.name === 'noevia_novie_pass');
    check(cookies.length === 1 && cookies[0].httpOnly && cookies[0].secure && cookies[0].sameSite === 'Strict' && cookies[0].path === '/api/novie-tab', `${at}: the unlock is a cookie no script can read`, cookies.map((c) => ({ ...c, value: '' })));
    check((await ctx.cookies(`${base}/api/chat`)).every((c) => c.name !== 'noevia_novie_pass'), `${at}: and no other route gets it`);
    await fits('hello');
    await shot('2-hello');
    if (size.phone) {
      await page.locator('[data-phone-tab="agent"]').tap();
      const menu = page.locator('[data-phone-menu]');
      await page.waitForTimeout(500);
      check(/Novie/.test(await menu.locator('h2').first().innerText()), `${at}: the phone's menu is called Novie`);
      await shot('12-menu');
      await page.locator('[data-menu-close]').evaluate((b) => b.click());
      await page.waitForTimeout(500);
    }

    await say(`what's up ${WORD}`);
    await answered(1);
    check(/All good here\./.test(await page.locator('[data-novie-said]').last().innerText()), `${at}: small talk gets an answer`);
    await say('#tool What is my lemon tree called?');
    await page.getByText('Using: memory').waitFor({ timeout: 8000 });
    await shot('3-uses');
    await answered(2);
    await say('#foreign show me');
    await answered(3);
    check(await page.evaluate(() => !window.__bad && !document.querySelector('.nt script, .nt img, .nt [onerror]')), `${at}: her words run nothing and fetch nothing`);
    await fits('chat');
    await shot('4-chat');

    await say('#command please');
    const ask = page.locator('[data-novie-ask]');
    await ask.waitFor();
    await page.waitForTimeout(300);
    // On a phone on its side the card starts at its top; a scroll shows the end.
    if (size.height < 480) await page.locator('.nt-scroll').evaluate((el) => el.scrollBy(0, 160));
    await page.waitForFunction(() => !document.querySelector('[data-novie-allow]').disabled, null, { timeout: 4000 }).catch(() => {});
    check(await page.locator('[data-novie-allow]').isEnabled(), `${at}: a short command can be allowed at once`);
    check(await ask.locator('pre').innerText() === 'rm -rf /tmp/made-up-folder', `${at}: the command as it is`);
    check(/Ends in [45]:\d\d\. Then nothing runs\./.test(await ask.innerText()), `${at}: the time that is left`, await ask.innerText());
    await fits('question');
    await shot('5-question');
    const before = (await door(base)).touches;
    await page.locator('[data-novie-allow]').click();
    await answered(4);
    check((await door(base)).touches === before + 1, `${at}: allowed with a touch of its own`);
    check(/You allowed it, this once\./.test(await page.locator('.nt').innerText()) && /The folder is gone/.test(await page.locator('[data-novie-said]').last().innerText()), `${at}: and it ran`);

    await say('#long please');
    await ask.waitFor();
    await page.waitForTimeout(400);
    const allow = page.locator('[data-novie-allow]');
    check(await allow.isDisabled(), `${at}: a long command can't be allowed unread`);
    check(await page.locator('[data-novie-deny]').isVisible() && await page.locator('[data-novie-deny]').evaluate((b) => { const r = b.getBoundingClientRect(); return r.bottom <= innerHeight && document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.closest('button') === b; }), `${at}: "Deny" is in sight all the time`);
    check(/It goes on below: 161 lines in all/.test(await page.locator('[data-novie-more]').innerText()), `${at}: it says that it goes on`);
    await fits('long question');
    await shot('6-long');
    await page.locator('.nt-scroll').evaluate((el) => el.scrollBy(0, 600));
    await page.waitForTimeout(200);
    check(await allow.isDisabled(), `${at}: half of it is not enough`);
    await page.locator('[data-novie-more]').click();
    await page.waitForFunction(() => !document.querySelector('[data-novie-allow]').disabled, null, { timeout: 5000 }).catch(() => {});
    const end = await page.evaluate(() => { const e = document.querySelector('[data-novie-end]').getBoundingClientRect(), f = document.querySelector('.nt-foot').getBoundingClientRect(); return { end: e.bottom, foot: f.top, enabled: !document.querySelector('[data-novie-allow]').disabled }; });
    check(end.enabled && end.end <= end.foot + 2, `${at}: after its end was in view, it can`, end);
    await shot('7-long-end');
    const touches = (await door(base)).touches;
    await page.locator('[data-novie-deny]').click();
    await answered(5);
    check((await door(base)).touches === touches && /You said no\. Nothing ran\./.test(await page.locator('.nt').innerText()), `${at}: "Deny" takes no touch`);

    // Stop, and a reload in mid-answer.
    await say('#slow tell me everything');
    await page.waitForFunction(() => /word12/.test(document.querySelector('[data-novie-live]')?.textContent || ''), null, { timeout: 8000 });
    await shot('8-answering');
    const words = await page.evaluate(() => [localStorage, sessionStorage].map((s) => JSON.stringify(s)).join('') + document.title + location.href + document.cookie);
    check(!words.includes(WORD) && !words.includes('lemon') && !words.includes('noevia_novie_pass'), `${at}: nothing of it in the browser's stores`);
    await page.reload();
    await page.getByText('Still answering.').waitFor({ timeout: 15000 });
    check(await page.locator('[data-novie-him]').count() === 6, `${at}: a reload finds the chat and the running answer again`, await page.locator('[data-novie-him]').count());
    await page.locator('[data-novie-stop]').click();
    await answered(6);
    check(/word12/.test(await page.locator('[data-novie-said]').last().innerText()), `${at}: Stop, and what she had said is there`);
    check(!(await page.locator('[data-novie-first]').count()), `${at}: no second sentence`);

    await door(base, { wakes: new Date().setHours(5, 0, 0, 0), novie: 'asleep' });
    await say('#asleep good night');
    await page.getByText(/She’ll find this at/).waitFor({ timeout: 5000 });
    if (size.phone) check(await page.locator('.nt-bar small').evaluate((e) => e.scrollWidth <= e.clientWidth + 1), `${at}: the bar says it whole`);
    await shot('9-asleep');
    await answered(7);
    await door(base, { novie: 'awake', away: true });
    await say('are you there?');
    await page.getByText('Your message is back in the box.').waitFor({ timeout: 5000 });
    check(await box.inputValue() === 'are you there?', `${at}: his words are back in the box`);
    await fits('away');
    await shot('10-away');
    await door(base, { away: false });
    const last = (await door(base)).heard.filter((h) => h.do === 'send').at(-1).message_id;
    await page.locator('[data-novie-send]').click();
    await answered(8);
    check((await door(base)).heard.filter((h) => h.do === 'send').at(-1).message_id === last, `${at}: sent again under the same number`);

    // The line breaks and nothing gets through: what she had said stays, and her answer is there once it does.
    await page.route('**/api/novie-tab/status', (r) => r.abort());
    await say('#cut What is my lemon tree called?');
    await page.getByText('The connection is gone.').waitFor({ timeout: 8000 });
    check(await page.locator('[data-novie-him]').last().innerText() === '#cut What is my lemon tree called?' && await box.inputValue() === '', `${at}: without a connection his message stays where it is`);
    await fits('no connection');
    await shot('14-no-connection');
    await page.unroute('**/api/novie-tab/status');
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await answered(9);
    check(/Bertha, of course\./.test(await page.locator('[data-novie-said]').last().innerText()), `${at}: and her answer comes by itself`);

    // Asleep, and the page opened again.
    await door(base, { novie: 'asleep' });
    await say('#asleep #night #slow for tomorrow'); // however long the reload takes, she still sleeps
    await page.getByText(/She’ll find this at/).waitFor({ timeout: 5000 });
    await page.reload();
    await page.getByText(/She’ll find this at/).waitFor({ timeout: 15000 });
    check(/Asleep until|until/.test(await page.locator('.nt-bar small').innerText()) && !(await page.getByText('Still answering.').count()), `${at}: found again, she still sleeps`);
    await page.locator('[data-novie-stop]').click();
    await answered(10);
    await door(base, { novie: 'awake' });
    await page.reload();
    await answered(10);

    // Asleep over an answer; a message she keeps; a line to her that broke. Nothing offers to send again what she has.
    await say('#dozes and then');
    await page.getByText(/She goes on then\./).waitFor({ timeout: 8000 });
    await fits('asleep over an answer');
    await shot('16-goes-on');
    await answered(11);
    await say('#fail-kept #quiet');
    await page.locator('[data-novie-failed="kept"]').waitFor({ timeout: 8000 });
    check(/She has your message/.test(await page.locator('[data-novie-failed="kept"]').innerText()) && await box.inputValue() === '', `${at}: kept: she has it, and the box is empty`);
    await fits('kept');
    await shot('17-kept');
    await page.waitForTimeout(4500);
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await page.getByText('Here I am again.').waitFor({ timeout: 8000 });
    check(await page.locator('[data-novie-failed]').count() === 0, `${at}: and then her answer is there`);
    await say('#fail-away what now');
    await page.locator('[data-novie-failed="away"]').waitFor({ timeout: 8000 });
    await shot('18-line-broke');
    await page.getByText('I had it after all.').waitFor({ timeout: 15000 });
    check(await page.locator('[data-novie-failed]').count() === 0, `${at}: the line to her broke, and the answer is found by itself`);

    await say('#fail-limit and so on');
    await answered(14);
    check(await page.locator('[data-novie-failed]').count() === 0 && /I was about to say/.test(await page.locator('[data-novie-said="completed"]').last().innerText()), `${at}: her step limit: what she says about it is an answer`);

    // Told in the middle of an answer: beside the button that waits, and she reads it after the step she is at.
    await say('#steps please');
    await page.locator('[data-novie-stop]:not([disabled])').waitFor({ timeout: 8000 });
    await box.fill('Look in the left folder');
    await page.locator('[data-novie-tell]').waitFor({ timeout: 8000 });
    await fits('two buttons');
    await shot('24-two-buttons');
    if (size.phone || size.touch) await page.locator('[data-novie-tell]').tap(); else await page.locator('[data-novie-tell]').click();
    await page.locator('[data-novie-told="step"], [data-novie-told="read"]').waitFor({ timeout: 8000 });
    await shot('25-told');
    await answered(15);
    const talk = await page.locator('[data-novie-him], [data-novie-said]').allInnerTexts();
    check(/that helped: Look in the left folder/.test(talk.at(-1)) && /Look in the left folder/.test(talk.at(-2)) && /#steps/.test(talk.at(-3)), `${at}: his hint stands before the answer it went into`, talk.slice(-3));
    // Stopped in the middle of a step: she has it with his next message.
    await say('#tillstop please');
    await page.locator('[data-novie-stop]:not([disabled])').waitFor({ timeout: 8000 });
    await box.fill('And in the right one');
    if (size.phone || size.touch) await page.locator('[data-novie-tell]').tap(); else await page.locator('[data-novie-tell]').click();
    await page.locator('[data-novie-told="step"]').waitFor({ timeout: 8000 });
    await page.locator('[data-novie-stop]').click();
    await page.locator('[data-novie-next]').waitFor({ timeout: 15000 });
    check(await page.locator('[data-novie-next]').innerText() === 'Novie has this for your next message.' && await box.inputValue() === '', `${at}: stopped in the middle of a step, she has his hint for his next message`);
    await fits('stopped, with a hint');
    await shot('26-next');
    await door(base, { older: 'waiting' });
    await page.reload();
    await answered(15);

    // He writes while she answers: it waits in its order, and one that waits can be taken back.
    await say('#slow once more');
    await page.waitForFunction(() => /word3/.test(document.querySelector('[data-novie-live]')?.textContent || ''), null, { timeout: 8000 });
    await say('and how is my lemon tree?');
    await say('this one not');
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-waits="there"]').length === 2, null, { timeout: 8000 });
    check(/She reads this next\./.test(await page.locator('[data-novie-waits]').first().innerText()), `${at}: what waits says which comes next`);
    await fits('waiting');
    await box.fill('One more thing');
    check(await page.locator('[data-novie-send="later"]').innerText() === 'Send when Novie is done' && await page.locator('[data-novie-stop]').isVisible(), `${at}: the button says that it waits, and Stop is beside it`);
    await fits('waiting, and writing on');
    await shot('19-waiting');
    await box.fill('');
    // The door of today has no list of what waits: after a reload the page says how many, and the talk goes on.
    check(await page.locator('[data-novie-tell]').count() === 0, `${at}: a door that can't be told anything has no button for it`);
    await door(base, { older: 'days' });
    await page.reload();
    await page.locator('[data-novie-more-wait]').waitFor({ timeout: 15000 });
    check(/^2 more of your messages wait/.test(await page.locator('[data-novie-more-wait]').innerText()), `${at}: with today's door it says how many wait`);
    await door(base, { older: false });
    await page.reload();
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-waits="there"]').length === 2, null, { timeout: 15000 });
    check(/and how is my lemon tree\?/.test(await page.locator('[data-novie-waits]').first().innerText()), `${at}: after a reload what waits is there, in his words`);
    const back = page.locator('[data-novie-change]').last();
    if (size.phone || size.touch) await back.tap(); else await back.click();
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-waits]').length === 1, null, { timeout: 8000 });
    check(await box.inputValue() === 'this one not', `${at}: taken back, his words are in the box`);
    await box.fill('');
    await page.locator('[data-novie-stop]').click();
    await answered(17);
    const all = (await door(base)).history.map((h) => h.text);
    check(/Bertha, of course\./.test(await page.locator('[data-novie-said]').last().innerText()) && !all.includes('this one not'), `${at}: the next one has its answer, and she never read the one taken back`);

    // Her question while he reads further up.
    await say('#command while I read');
    // Up only once she has begun: before her first word the page still follows his own message.
    await page.waitForFunction(() => /I want/.test(document.querySelector('[data-novie-live]')?.textContent || ''), null, { timeout: 8000 });
    await page.locator('.nt-scroll').evaluate((el) => { el.scrollTop = 0; });
    const pill = page.locator('[data-novie-below="question"]');
    await pill.waitFor({ timeout: 8000 });
    check(/question/.test(await pill.innerText()), `${at}: a question below is said to be one`);
    await fits('question below');
    await shot('15-question-below');
    if (size.phone || size.touch) await pill.tap(); else await pill.click();
    await pill.waitFor({ state: 'detached', timeout: 5000 });
    check(await ask.evaluate((c) => { const r = c.getBoundingClientRect(), v = document.querySelector('.nt-scroll').getBoundingClientRect(); return r.top < v.bottom - 40 && r.bottom > v.top + 40; }), `${at}: one press and it is there`);
    await page.locator('[data-novie-deny]').click();
    await answered(18);

    await door(base, { gone: true });
    await page.reload();
    await page.locator('[data-novie-retry]').waitFor({ timeout: 15000 });
    await page.waitForTimeout(300);
    await fits('not reachable');
    await shot('11-unreachable');
    await door(base, { gone: false });
    await page.locator('[data-novie-retry]').click();
    await answered(18);
    await door(base, { approvalMs: 2500 });
    await say('#command and I do nothing');
    await page.getByText('The 5 minutes are over. Nothing ran.').waitFor({ timeout: 9000 });
    check(true, `${at}: without an answer it ends by itself`);
    if (!size.phone && !size.touch) {
      // Out, and in again with the password only, while her door is out of reach: nothing of the old chat may show.
      check((await page.locator('.nt').innerText()).includes('lemon'), `${at}: the chat is on the page before he signs out`);
      await door(base, { gone: true });
      await page.getByRole('button', { name: /QA Tester/ }).last().click();
      await page.getByRole('menuitem', { name: 'Sign out' }).click();
      await page.locator('input[autocomplete^="username"], button:has-text("Use a password instead")').first().waitFor({ timeout: 15000 });
      await signIn(page);
      await page.evaluate(() => { window.location.hash = '#/agents'; });
      await page.locator('[data-novie-retry]').waitFor({ timeout: 15000 });
      const left = await page.locator('body').innerHTML();
      check(!left.includes('lemon') && !left.includes(WORD) && !left.includes('word12'), `${at}: after a sign-out no old line is there`);
      await shot('13-signed-in-again');
    }
    check(wrong.length === 0, `${at}: no error, no request elsewhere, no word in the console`, wrong.slice(0, 4));
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await ctx.pages()[0]?.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-broken.png`) }).catch(() => {}); } finally { await ctx.close(); child.kill(); }
}

/** The buttons of the box in the longest words, on narrow phones: a second line is fine, a cut word is not. */
async function narrow(browser) {
  for (const locale of ['en-GB', 'de-DE']) {
    const { child, base } = await stub(true);
    const ctx = await browser.newContext({ viewport: { width: 393, height: 852 }, colorScheme: 'dark', isMobile: true, hasTouch: true, reducedMotion: 'reduce', locale: 'en-GB' });
    try {
      await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
      await ctx.addInitScript(() => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify('dark')); } catch { /* none */ } });
      const page = await ctx.newPage();
      await page.goto(`${base}/#/agents`);
      await signIn(page);
      await page.goto(`${base}/#/agents`);
      await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
      await passkey(ctx, page, base);
      if (locale !== 'en-GB') { await ctx.addInitScript((l) => { Object.defineProperty(navigator, 'languages', { value: [l] }); Object.defineProperty(navigator, 'language', { value: l }); }, locale); await page.reload(); }
      await page.locator('[data-novie-unlock]').click();
      const box = page.locator('[data-novie-box]');
      await box.waitFor({ timeout: 15000 });
      await box.fill('#slow'); await page.locator('[data-novie-send]').tap();
      await page.locator('[data-novie-stop]:not([disabled])').waitFor({ timeout: 8000 });
      await box.fill('Schau bitte auch im linken Ordner nach');
      await page.locator('[data-novie-send="later"]').tap();
      await page.locator('[data-novie-waits="there"]').waitFor({ timeout: 8000 });
      await box.fill('Und dann noch das hier');
      await page.locator('[data-novie-tell]').waitFor({ timeout: 8000 });
      for (const width of [393, 320]) {
        await page.setViewportSize({ width, height: 852 });
        await page.waitForTimeout(200);
        const seen = await page.evaluate(() => [...document.querySelectorAll('.nt-box .nt-acts button, .nt-queue button, .nt-queue p')].map((b) => { const r = b.getBoundingClientRect(); return { what: b.textContent.trim() || b.getAttribute('aria-label'), cut: b.scrollWidth > b.clientWidth + 1 || b.scrollHeight > b.clientHeight + 1, out: r.left < 0 || r.right > innerWidth + 0.5, h: Math.round(r.height), button: b.tagName === 'BUTTON' }; }));
        check(seen.length >= 6 && seen.every((x) => !x.cut && !x.out && (!x.button || x.h >= 44)), `${locale} at ${width}: every word of the buttons is there`, seen);
        check(locale === 'en-GB' || seen.some((x) => x.what === 'Novie jetzt sagen'), `${locale} at ${width}: in his language`, seen.map((x) => x.what));
        const l = await layout(page);
        check(l.lies === 0, `${locale} at ${width}: nothing lies over his words`);
        const near = await page.evaluate(() => { const b = [...document.querySelectorAll('.nt-box .nt-acts button')].map((x) => x.getBoundingClientRect()); return b.some((x, i) => b.slice(i + 1).some((y) => Math.max(y.left - x.right, x.left - y.right, y.top - x.bottom, x.top - y.bottom) < 7)); });
        check(!near, `${locale} at ${width}: the buttons don't touch`);
        await page.screenshot({ path: path.join(OUT, `narrow-${width}-${locale}.png`) });
      }
      // Too long for now: he is told while he writes, and it can still wait.
      await box.fill('Wort '.repeat(1000));
      await page.locator('[data-novie-long]').waitFor({ timeout: 5000 });
      const row = await page.locator('[data-novie-long]').boundingBox();
      check(await page.locator('[data-novie-tell]').count() === 0 && await page.locator('[data-novie-send="later"]').isVisible() && row.x >= 0 && row.x + row.width <= 320.5, `${locale} at 320: too long for now is said, and it can wait`);
      await page.screenshot({ path: path.join(OUT, `narrow-320-${locale}-long.png`) });
    } catch (e) { check(false, `${locale}: ${String(e).split('\n')[0]}`); await ctx.pages()[0]?.screenshot({ path: path.join(OUT, `narrow-${locale}-broken.png`) }).catch(() => {}); } finally { await ctx.close(); child.kill(); }
  }
}

async function off(browser) {
  const { child, base } = await stub(false);
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 720 }, reducedMotion: 'reduce' });
  try {
    const page = await ctx.newPage();
    const asked = [];
    page.on('request', (r) => { if (/novie-tab|NovieChat/.test(r.url())) asked.push(r.url()); });
    await page.goto(`${base}/#/agents`);
    await signIn(page);
    await page.goto(`${base}/#/agents`);
    await page.locator('[data-bare-composer]').waitFor({ timeout: 20000 });
    await page.waitForTimeout(600);
    check(asked.length === 0, 'switched off: not one request, not even for its code', asked);
    check(await page.locator('[data-novie-tab]').count() === 0 && /^Agents/.test(await page.locator('.slim-item').first().innerText()), 'switched off: the tab is Agents, as it is today');
    check(!/novieTab/.test(await (await fetch(`${base}/api/features`)).text()), 'switched off: no hint in the feature list');
    await page.screenshot({ path: path.join(OUT, 'off-1280x720.png') });
  } finally { await ctx.close(); child.kill(); }
}

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    const wanted = SIZES.filter((s) => (process.env.QA_SIZE ? process.env.QA_SIZE.split(',').includes(s.name) : !s.asked));
    await Promise.all([off(browser), narrow(browser), ...wanted.map(async (size) => { for (const scheme of ['dark', 'light']) await walk(browser, size, scheme); })]);
  } finally { await browser.close(); }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
