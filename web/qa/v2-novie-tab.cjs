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
const { steady } = require('./steady.cjs');
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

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
  const port = takePort();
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
    // What he typed is there after a reload; locked, the page says nothing about it.
    await box.fill('half a thought');
    await page.reload();
    await box.waitFor({ timeout: 15000 });
    check(await box.inputValue() === 'half a thought', `${at}: what he typed outlives a reload`);
    await door(base, { forget: true });
    await page.reload();
    await page.locator('[data-novie-unlock]').waitFor({ timeout: 15000 });
    check(!/half a thought|message|box/i.test(await page.locator('.nt').innerText()), `${at}: locked, the page says nothing about it`);
    await page.locator('[data-novie-unlock]').click();
    await box.waitFor({ timeout: 15000 });
    check(await box.inputValue() === 'half a thought', `${at}: and unlocked it is there`);
    await box.fill('');
    if (size.phone) {
      await page.locator('main [data-menu-button]').first().tap(); // her own tab, pressed again, goes to the end of the talk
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
    // Also on a phone on its side: nobody scrolls anything.
    await page.waitForFunction(() => !document.querySelector('[data-novie-allow]').disabled, null, { timeout: 4000 }).catch(() => {});
    check(await page.locator('[data-novie-allow]').isEnabled(), `${at}: a short command can be allowed at once`);
    check(await ask.locator('pre').innerText() === 'rm -rf /tmp/made-up-folder', `${at}: the command as it is`);
    check(/Ends in [45]:\d\d\. Then nothing runs\./.test(await ask.innerText()), `${at}: the time that is left`, await ask.innerText());
    await fits('question');
    await shot('5-question');
    const before = (await door(base)).touches;
    await (await steady(page.locator('[data-novie-allow]'))).click();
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
    await (await steady(page.locator('[data-novie-deny]'))).click();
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
    check(/^Novie has your message and answers it as soon as she is back\.$/.test((await page.locator('[data-novie-failed="kept"]').innerText()).trim()) && await box.inputValue() === '', `${at}: kept: she has it, and the box is empty`);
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
    // A low view, one that waits and one that he writes: one line stands for the list, and three lines of the talk stay in view.
    if (size.height < 480) {
      const room = async () => ({ ...await page.evaluate(() => { const r = (q) => document.querySelector(q)?.getBoundingClientRect(), line = document.querySelector('[data-novie-waits-line]'); const free = [...document.querySelectorAll('.nt-box button')].filter((b) => b.getClientRects().length).every((b) => { const x = b.getBoundingClientRect(); return b.contains(document.elementFromPoint(x.x + x.width / 2, x.y + x.height / 2)); }); return { list: Math.round(r('[data-novie-queue]')?.height ?? 0), says: line.innerText.trim(), cut: line.scrollWidth > line.clientWidth + 1, free, words: Math.round(r('[data-novie-box]').width) }; }), talk: await talkSeen(page) });
      const closed = await room();
      check(closed.talk >= 84 && closed.list === 0 && closed.says === '2 messages wait' && !closed.cut && closed.free && closed.words >= 120, `${at}: one line stands for what waits, and three lines of the talk are in view`, closed);
      await shot('19-waits-line');
      await page.locator('[data-novie-waits-line]').tap();
      const open = await room();
      check(open.list >= 44 && open.free && await page.locator('[data-novie-waits]').first().isVisible(), `${at}: a tap opens the list, and every button is still in reach`, open);
      await shot('19-waits-open');
      await page.locator('[data-novie-waits-line]').tap();
    }
    await shot('19-waiting');
    await box.fill('');
    // The door of today has no list of what waits: after a reload the page says how many, and the talk goes on.
    check(await page.locator('[data-novie-tell]').count() === 0, `${at}: a door that can't be told anything has no button for it`);
    await door(base, { older: 'days' });
    await page.reload();
    if (size.height < 480) {
      const line = page.locator('[data-novie-waits-line]'); await line.waitFor({ timeout: 15000 });
      check((await line.innerText()).trim() === '2 messages wait' && !(await page.locator('[data-novie-more-wait]').isVisible()), `${at}: with today's door the line says how many wait`);
      await line.tap();
    }
    await page.locator('[data-novie-more-wait]').waitFor({ timeout: 15000 });
    check(/^2 more of your messages wait/.test(await page.locator('[data-novie-more-wait]').innerText()), `${at}: with today's door it says how many wait`);
    await door(base, { older: false });
    await page.reload();
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-waits="there"]').length === 2, null, { timeout: 15000 });
    if (size.height < 480) await page.locator('[data-novie-waits-line]').tap();
    await page.locator('[data-novie-waits]').first().waitFor({ timeout: 4000 });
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
    await (await steady(page.locator('[data-novie-deny]'))).click();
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
  } catch (e) {
    const page = ctx.pages()[0], stood = String(e.stack).split('\n').find((l) => l.includes('v2-novie-tab.cjs')) ?? '';
    const there = await page?.evaluate(() => ({ box: document.querySelector('[data-novie-box]')?.value, note: document.querySelector('[data-novie-note]')?.textContent, end: document.querySelector('.nt-col')?.innerText.slice(-200) })).catch(() => null);
    check(false, `${at}: ${String(e).split('\n')[0]}`, { stood: stood.trim(), there, heard: (await door(base).catch(() => null))?.heard?.slice(-5).map((h) => [h.do, h.text]) });
    await page?.screenshot({ path: path.join(OUT, `${size.name}-${scheme}-broken.png`) }).catch(() => {});
  } finally { await ctx.close(); child.kill(); }
}

/** What she is doing elsewhere, in the longest words: whole on a narrow phone, gone when she is done, and nothing of it while the page is locked. */
async function elsewhere(browser) {
  // The three with the longest words.
  const SAYS = {
    'en-GB': { t3: 'Busy in T3', chat: 'Busy in another chat', own: 'Doing something of her own', memory: 'looking into her memory' },
    'de-DE': { t3: 'In T3 beschäftigt', chat: 'In anderem Chat beschäftigt', own: 'Macht etwas Eigenes', memory: 'sieht in ihrem Gedächtnis nach' },
    'fr-FR': { t3: 'Occupée dans T3', chat: 'Dans une autre discussion', own: 'Occupée à quelque chose à elle', memory: 'consulte sa mémoire' },
  };
  for (const [locale, its] of Object.entries(SAYS)) {
    const { child, base } = await stub(true);
    const ctx = await browser.newContext({ viewport: { width: 393, height: 852 }, colorScheme: 'dark', isMobile: true, hasTouch: true, reducedMotion: 'reduce', locale: 'en-GB' });
    const words = 'Finding out why the search in the settings misses some words', thread = 'Search in Noevia, and the settings that nobody can ever find';
    const long = { kind: 'elsewhere', words, done: null, of: null, since: Date.now() - 600000, step: 'memory', where: 't3', thread };
    try {
      await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
      await ctx.addInitScript(() => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify('dark')); } catch { /* none */ } });
      const page = await ctx.newPage();
      await page.goto(`${base}/#/agents`);
      await signIn(page);
      await door(base, { doing: long });
      await page.goto(`${base}/#/agents`);
      await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
      await passkey(ctx, page, base);
      if (locale !== 'en-GB') { await ctx.addInitScript((l) => { Object.defineProperty(navigator, 'languages', { value: [l] }); Object.defineProperty(navigator, 'language', { value: l }); }, locale); await page.reload(); }
      await page.locator('[data-novie-unlock]').waitFor({ timeout: 15000 });
      check(!/T3|settings/.test(await page.locator('.nt').innerText()) && await page.locator('[data-novie-doing]').count() === 0, `${locale}: locked, nothing of what she does`);
      await page.locator('[data-novie-unlock]').click();
      const row = page.locator('[data-novie-doing]');
      await row.waitFor({ timeout: 15000 });
      const own = 'Drawing the harbour again, because the water was not right yet';
      for (const [name, doing, says, has] of [
        ['elsewhere', long, its.t3, [words, its.memory]],
        ['thread', { ...long, words: null, step: 'browsing', where: null }, its.chat, [thread]],
        ['own', { kind: 'own', words: own, done: null, of: null, since: Date.now() - 600000 }, its.own, [own]],
      ]) {
        await door(base, { doing });
        // Not older than one look: no reload, and nobody presses anything.
        await page.waitForFunction((w) => document.querySelector('[data-novie-doing]')?.textContent.includes(w), has[0], { timeout: 9000 });
        for (const [width, height] of [[1280, 720], [568, 320], [393, 852], [320, 568]]) {
          await page.setViewportSize({ width, height });
          await page.waitForTimeout(250);
          const seen = await page.evaluate(() => { const look = (e) => { if (!e) return null; const r = e.getBoundingClientRect(); return { text: e.textContent, cut: e.scrollWidth > e.clientWidth + 1 || e.scrollHeight > e.clientHeight + 1, out: r.left < 0 || r.right > innerWidth, h: Math.round(r.height), top: r.top, bottom: r.bottom }; }; return { small: look(document.querySelector('.nt-bar small')), row: look(document.querySelector('[data-novie-doing]')), below: document.querySelector('.nt-scroll').getBoundingClientRect().top }; });
          check(seen.small?.text === says && !seen.small.cut && !seen.small.out, `${locale} at ${width}: ${name}: beside her name, whole`, seen.small);
          if (height > 480 && width !== 568) check(has.every((w) => seen.row.text.includes(w)) && !seen.row.cut && !seen.row.out && seen.row.h > 0 && seen.row.bottom <= seen.below + 0.5, `${locale} at ${width}: ${name}: all of it below her name`, seen);
          if (width >= 393) check(!seen.row || seen.row.h <= 40, `${locale} at ${width}: ${name}: two lines at most`, seen.row);
          await page.screenshot({ path: path.join(OUT, `doing-${name}-${width}-${locale}.png`) });
        }
      }
      await door(base, { doing: null });
      await page.waitForFunction(() => !document.querySelector('[data-novie-doing]'), null, { timeout: 9000 });
      check(/^(Awake|Wach|Réveillée)$/.test(await page.locator('.nt-bar small').innerText()), `${locale}: she is done, and it says that she is awake`, await page.locator('.nt-bar small').innerText());
    } catch (e) { check(false, `${locale}, elsewhere: ${String(e).split('\n')[0]}`); await ctx.pages()[0]?.screenshot({ path: path.join(OUT, `doing-${locale}-broken.png`) }).catch(() => {}); } finally { await ctx.close(); child.kill(); }
  }
}

/** He reads further up while the line of what she is doing comes, gets longer and goes: his text stands still on the screen, measured from the top of the window. */
async function still(browser) {
  for (const [width, height, lines] of [[390, 844, 2], [320, 568, 3]]) {
    const at = `further up at ${width}`, { child, base } = await stub(true);
    const ctx = await browser.newContext({ viewport: { width, height }, colorScheme: 'dark', isMobile: true, hasTouch: true, reducedMotion: 'reduce', locale: 'en-GB' });
    try {
      await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
      const page = await ctx.newPage();
      const words = 'she reads what stands here and goes on with it '.repeat(4);
      await door(base, { history: Array.from({ length: 40 }, (_, i) => ({ message: `m_${i}`, at: new Date(Date.now() - (90 - i) * 60000).toISOString(), who: i % 2 ? 'novie' : 'him', text: `Number ${i}. ${words}`, cut: false, pictures: 0 })) });
      await page.goto(`${base}/#/agents`);
      await signIn(page);
      await page.goto(`${base}/#/agents`);
      await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
      await passkey(ctx, page, base);
      await page.locator('[data-novie-unlock]').click();
      await page.getByText('Number 39.').first().waitFor({ timeout: 15000 });
      await page.locator('.nt-scroll').evaluate((el) => { el.scrollTop = Math.round(el.scrollHeight / 2); });
      await page.waitForTimeout(400);
      await page.evaluate(() => { const el = document.querySelector('.nt-scroll'), from = el.getBoundingClientRect().top; window.reads = [...el.querySelectorAll('[data-line]')].find((x) => x.getBoundingClientRect().top >= from); });
      const place = () => page.evaluate(() => ({ top: window.reads.isConnected ? window.reads.getBoundingClientRect().top : null, line: document.querySelector('[data-novie-doing]')?.getBoundingClientRect().height ?? 0 }));
      const was = await place();
      const one = { kind: 'own', words: 'Drawing', done: null, of: null, since: null }, long = { kind: 'elsewhere', words: 'Finding out why the search in the settings misses some words', done: null, of: null, since: Date.now() - 600000, step: 'memory', where: 't3', thread: null };
      for (const [what, doing, tall] of [['one line comes', one, 1], ['it gets longer', long, lines], ['it is one line again', one, 1], ['it goes', null, 0], ['the long one comes at once', long, lines], ['and goes', null, 0]]) {
        await door(base, { doing });
        await page.evaluate(() => window.dispatchEvent(new Event('online'))); // she is asked at once
        await page.waitForFunction((w) => (document.querySelector('[data-novie-doing]')?.textContent ?? '').startsWith(w ?? '') && !!document.querySelector('[data-novie-doing]') === (w !== null), doing?.words ?? null, { timeout: 25000 });
        await page.waitForTimeout(250);
        const now = await place();
        check(now.top !== null && Math.abs(now.top - was.top) <= 0.5, `${at}: ${what}: what he reads stands still, moved ${now.top === null ? 'away' : (now.top - was.top).toFixed(1)} px`, { was, now });
        check(tall === 0 ? now.line === 0 : Math.round((now.line - 2) / 18) === tall, `${at}: ${what}: ${tall} lines`, now);
        await page.screenshot({ path: path.join(OUT, `still-${width}-${what.replace(/ /g, '-')}.png`) });
      }
    } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await ctx.pages()[0]?.screenshot({ path: path.join(OUT, `still-${width}-broken.png`) }).catch(() => {}); } finally { await ctx.close(); child.kill(); }
  }
}

/** She writes first: it is there by itself, with a dot until it was really before him, and her door hears of it only then. On his other device too. */
async function writesFirst(browser) {
  for (const [name, view] of [['a phone', { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true }], ['a computer', { viewport: { width: 1280, height: 720 } }]]) {
    const { child, base } = await stub(true), at = `writes first, ${name}`, open = [];
    const device = async () => {
      const ctx = await browser.newContext({ ...view, colorScheme: 'dark', reducedMotion: 'reduce', locale: 'en-GB' }); open.push(ctx);
      await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const page = await ctx.newPage(), wrong = []; page.on('pageerror', (e) => wrong.push(String(e)));
      await page.goto(`${base}/#/agents`); await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
      await passkey(ctx, page, base); await page.locator('[data-novie-unlock]').click(); await page.locator('[data-novie-box]').waitFor({ timeout: 15000 });
      return { page, wrong };
    };
    const seen = async () => (await door(base)).heard.filter((h) => h.do === 'seen' && h.mark !== '0000000000001').length; // with the very first moment the page only asks how far he has seen
    const look = (page) => page.evaluate(() => window.dispatchEvent(new Event('online'))); // she is asked at once
    const state = (page, text) => page.evaluate((x) => { const el = document.querySelector('.nt-scroll'), it = [...document.querySelectorAll('[data-novie-began]')].find((e) => e.textContent.includes(x)), r = it?.getBoundingClientRect(), v = el.getBoundingClientRect(), dot = it?.querySelector('[data-novie-new]')?.getBoundingClientRect(); return { there: !!it, dot: !!dot, drawn: !!dot && dot.width > 0 && dot.left >= 0, top: r ? Math.round(r.top - v.top) : null, high: r ? Math.round(r.height) : null, below: Math.round(el.scrollHeight - el.scrollTop - el.clientHeight), pill: document.querySelector('[data-novie-below]')?.dataset.novieBelow ?? null, menu: document.querySelectorAll('[data-novie-wrote]').length }; }, text);
    try {
      await door(base, { history: Array.from({ length: 30 }, (_, i) => ({ message: `m_${i}`, at: new Date(Date.now() - (90 - i) * 60000).toISOString(), who: i % 2 ? 'novie' : 'him', text: `Number ${i}. ${'she reads what stands here and goes on with it '.repeat(3)}`, cut: false, pictures: 0 })) });
      const { page, wrong } = await device();
      await page.waitForTimeout(600);
      // In a round of her own, as it will be. Nobody presses anything and nothing is loaded again.
      await door(base, { doing: { kind: 'own', words: null, done: null, of: null, since: null } }); await look(page); await page.waitForTimeout(600);
      const t0 = Date.now();
      await door(base, { begins: 'Bertha has her **first bud**.' });
      const came = await page.locator('[data-novie-began]').waitFor({ timeout: 12000 }).then(() => true, () => false);
      check(came && Date.now() - t0 < 9000, `${at}: it is there by itself after ${((Date.now() - t0) / 1000).toFixed(1)} s`);
      await page.waitForFunction(() => !document.querySelector('[data-novie-new]'), null, { timeout: 4000 }).catch(() => {});
      await page.waitForTimeout(300);
      const read = await state(page, 'first bud');
      check(!read.dot && read.menu === 0 && read.below < 48 && await seen() === 1, `${at}: it was before him, so the dot is gone and her door knows`, { read, seen: await seen() });
      check(/^(Today|Yesterday), /.test(await page.evaluate(() => document.querySelector('[data-novie-began]').previousElementSibling?.textContent ?? '')), `${at}: when that was stands above it`);
      await page.screenshot({ path: path.join(OUT, `first-${name.slice(2)}-1-read.png`) });

      // He reads further up.
      await page.locator('.nt-scroll').evaluate((el) => { el.dispatchEvent(new WheelEvent('wheel', { deltaY: -400, bubbles: true })); el.scrollTop = 200; }); await page.waitForTimeout(500);
      await door(base, { begins: 'And the lime has two.' }); await look(page); await page.waitForFunction(() => document.querySelectorAll('[data-novie-began]').length === 2, null, { timeout: 8000 }); await page.waitForTimeout(900);
      const away = await state(page, 'the lime');
      check(away.dot && away.menu > 0 && away.pill === 'new' && away.below > 200 && await seen() === 1, `${at}: he reads further up: he stays there, a line says that there is something new, and nobody claims that he has seen it`, { away, seen: await seen() });
      await page.screenshot({ path: path.join(OUT, `first-${name.slice(2)}-2-away.png`) });
      // His other device shows it as new; there he sees it, and here the dot goes.
      const second = await device(); await second.page.locator('[data-novie-began]').first().waitFor({ timeout: 9000 }); await second.page.waitForTimeout(1500);
      check(await seen() === 2 && !(await state(second.page, 'the lime')).dot, `${at}: seen on his other device`, { seen: await seen() });
      await look(page); await page.waitForTimeout(700);
      const here = await state(page, 'the lime');
      check(!here.dot && here.menu === 0, `${at}: and the dot goes here too`, here);

      // A long one: met at its beginning, and seen only with its end.
      await page.locator('.nt-scroll').evaluate((el) => { el.dispatchEvent(new WheelEvent('wheel', { deltaY: 9000, bubbles: true })); el.scrollTop = el.scrollHeight; }); await second.page.goto('about:blank'); await page.waitForTimeout(500);
      await door(base, { begins: `This is a long one.\n\n${Array.from({ length: 40 }, (_, i) => `Part ${i + 1}. ${'A few words about the garden. '.repeat(3)}`).join('\n\n')}\n\nThat was all.` }); await look(page); await page.waitForFunction(() => document.querySelectorAll('[data-novie-began]').length === 3, null, { timeout: 8000 }); await page.waitForTimeout(1200);
      const long = await state(page, 'That was all');
      check(long.top >= 0 && long.top < 80 && long.dot && long.drawn && await seen() === 2, `${at}: a long one is met at its beginning, and is not seen yet`, { long, seen: await seen() });
      await page.screenshot({ path: path.join(OUT, `first-${name.slice(2)}-3-long.png`) });
      await page.locator('.nt-scroll').evaluate(async (el) => { for (let i = 0; i < 200 && el.scrollHeight - el.scrollTop - el.clientHeight > 1; i += 1) { el.dispatchEvent(new WheelEvent('wheel', { deltaY: 300, bubbles: true })); el.scrollTop += 300; await new Promise((r) => { setTimeout(r, 20); }); } }); await page.waitForTimeout(1200);
      const end = await state(page, 'That was all');
      check(!end.dot && await seen() === 3, `${at}: read to its end`, { end, seen: await seen() });

      // Two at once, a long one and a short one after it: met at the beginning of the first, and the short one alone tells nothing.
      await door(base, { begins: [`Two at once.\n\n${Array.from({ length: 40 }, (_, i) => `Bit ${i + 1}. ${'A few words about the harbour. '.repeat(3)}`).join('\n\n')}`, 'And a short one.'] }); await look(page); await page.waitForFunction(() => document.body.innerText.includes('And a short one.'), null, { timeout: 8000 }); await page.waitForTimeout(900);
      const [one, two] = [await state(page, 'Two at once'), await state(page, 'And a short one')];
      check(one.top >= 0 && one.top < 80 && one.dot && two.dot && await seen() === 3, `${at}: two at once: met at the beginning of the first, and none is seen yet`, { one, two, seen: await seen() });
      await page.screenshot({ path: path.join(OUT, `first-${name.slice(2)}-5-two.png`) });
      await page.locator('.nt-scroll').evaluate(async (el) => { for (let i = 0; i < 200 && el.scrollHeight - el.scrollTop - el.clientHeight > 1; i += 1) { el.dispatchEvent(new WheelEvent('wheel', { deltaY: 300, bubbles: true })); el.scrollTop += 300; await new Promise((r) => setTimeout(r, 30)); } }); await page.waitForTimeout(900);
      const both = await seen();
      check(!(await state(page, 'Two at once')).dot && !(await state(page, 'And a short one')).dot && both > 3, `${at}: and both once he has read to the end`, { both });

      // Elsewhere in the app the sign in the menu says it. Locked, nothing does.
      await page.evaluate(() => { window.location.hash = '#/chat'; }); await page.waitForTimeout(500);
      await door(base, { begins: 'One more thing.' });
      await page.evaluate(() => { window.location.hash = '#/agents'; }); await page.waitForTimeout(100); await page.evaluate(() => { window.location.hash = '#/chat'; }); await page.waitForTimeout(1200);
      const menu = await page.evaluate(() => { const c = document.querySelector('[data-novie-wrote]'), r = c?.getBoundingClientRect(); return { dot: !!c && r.width > 3, says: c?.closest('button, a')?.textContent ?? '' }; });
      check(menu.dot && /has written to you/.test(menu.says) && await seen() === both, `${at}: on another page the sign in the menu says that she has written`, { menu, seen: await seen() });
      await page.screenshot({ path: path.join(OUT, `first-${name.slice(2)}-4-menu.png`) });
      await door(base, { forget: true }); await page.evaluate(() => { window.location.hash = '#/agents'; }); await page.locator('[data-novie-tab="locked"]').waitFor({ timeout: 9000 }); await page.waitForTimeout(500);
      check(await page.locator('[data-novie-wrote], [data-novie-new], [data-novie-began]').count() === 0 && !/One more thing/.test(await page.locator('body').innerText()) && await seen() === both, `${at}: locked, nothing says anything about it`);
      check(wrong.length === 0, `${at}: no error on the page`, wrong);
    } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await open[0]?.pages()[0]?.screenshot({ path: path.join(OUT, `first-${name.slice(2)}-broken.png`) }).catch(() => {}); } finally { for (const c of open) await c.close(); child.kill(); }
  }
}

/** Two real tabs of one browser, with its own storage and locks: each keeps its own draft over a reload, and one that is closed leaves its draft to the next new one. */
async function tabs(browser) {
  const { child, base } = await stub(true), at = 'two tabs', ctx = await browser.newContext({ viewport: { width: 1280, height: 720 }, colorScheme: 'dark', reducedMotion: 'reduce', locale: 'en-GB' }), wrong = [];
  try {
    await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    const tab = async (locked) => {
      const page = await ctx.newPage(); page.on('pageerror', (e) => wrong.push(String(e)));
      await page.goto(`${base}/#/agents`);
      if (locked) { await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 }); await passkey(ctx, page, base); await page.locator('[data-novie-unlock]').click(); }
      await page.locator('[data-novie-box]').waitFor({ timeout: 20000 }); await page.waitForTimeout(400);
      return page;
    };
    const box = (page) => page.locator('[data-novie-box]'), has = (page) => box(page).inputValue();
    const again = async (page) => { await page.reload(); await box(page).waitFor({ timeout: 20000 }); await page.waitForTimeout(400); };
    const one = await tab(true); await box(one).fill('My long message');
    const two = await tab(false);
    check(await has(two) === '', `${at}: the second one shows nothing of the first`, await has(two));
    await again(one);
    check(await has(one) === 'My long message' && await has(two) === '', `${at}: the first one is loaded again and has its words`, [await has(one), await has(two)]);
    await box(two).fill('Something else'); await again(two); await again(one);
    check(await has(one) === 'My long message' && await has(two) === 'Something else', `${at}: both loaded again, each has its own`, [await has(one), await has(two)]);
    await box(two).fill('One'); await two.locator('[data-novie-send]').click(); await two.waitForFunction(() => document.querySelector('[data-novie-said]') && !document.querySelector('[data-novie-live]'), null, { timeout: 20000 });
    check(await has(one) === 'My long message' && await has(two) === '', `${at}: sent in one, and the other keeps its words`, [await has(one), await has(two)]);
    // "Duplicate" gives the new tab a copy of the old one's own storage.
    const own = await one.evaluate(() => JSON.stringify(sessionStorage)); check(!/novieTab\.tab/.test(own), `${at}: a duplicate finds no name to share`, own);
    await one.close({ runBeforeUnload: false }); await two.waitForTimeout(500);
    check(await has(two) === '', `${at}: closed, and the one that is open is left alone`, await has(two));
    const three = await tab(false);
    check(await has(three) === 'My long message', `${at}: the next new one has what was left`, await has(three));
    await again(three); check(await has(three) === 'My long message', `${at}: and keeps it`, await has(three));
    check(wrong.length === 0, `${at}: no error on the page`, wrong);
  } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); } finally { await ctx.close(); child.kill(); }
}

/** He turns the phone while a long question is open: the row of buttons gets another height. "Allow once" comes on only with the end above it, and it does come on. */
async function turned(browser) {
  const { child, base } = await stub(true);
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: 'dark', isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
  try {
    await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
    const page = await ctx.newPage();
    await page.goto(`${base}/#/agents`);
    await signIn(page);
    await page.goto(`${base}/#/agents`);
    await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
    await passkey(ctx, page, base);
    await page.locator('[data-novie-unlock]').click();
    const box = page.locator('[data-novie-box]'), allow = page.locator('[data-novie-allow]');
    await box.waitFor({ timeout: 15000 });
    let n = 0;
    /** The lines under the question lead to what he hasn't had before him, its end or its beginning, until it can be allowed. */
    const all = async () => { for (let i = 0; i < 4 && await allow.isDisabled(); i += 1) { await page.locator('[data-novie-more]').evaluate((b) => b.click(), null, { timeout: 1500 }).catch(() => {}); await page.waitForTimeout(700); } };
    for (const [w, h] of [[390, 844], [375, 667], [320, 568]]) for (const [from, to, how] of [[[w, h], [h, w], 'press'], [[w, h], [h, w], 'hand'], [[h, w], [w, h], 'press'], [[h, w], [w, h], 'hand']]) {
      const at = `turned, ${from.join('x')} to ${to.join('x')}, ${how === 'press' ? 'with "It goes on below"' : 'by hand'}`;
      await page.setViewportSize({ width: w, height: h });
      await box.fill('#long please'); await page.locator('[data-novie-send]').tap();
      await page.locator('[data-novie-ask]').waitFor({ timeout: 10000 });
      await page.setViewportSize({ width: from[0], height: from[1] });
      await page.waitForTimeout(300);
      const off = await allow.isDisabled();
      await page.setViewportSize({ width: to[0], height: to[1] });
      await page.waitForTimeout(300);
      check(off && await allow.isDisabled(), `${at}: not before it is read`);
      if (how === 'press') {
        await page.locator('[data-novie-more]').tap();
        await page.waitForTimeout(700);
        const now = await page.evaluate(() => ({ end: document.querySelector('[data-novie-end]').getBoundingClientRect().bottom, row: document.querySelector('.nt-foot').getBoundingClientRect().top }));
        await all();
        check(now.end <= now.row + 2 && await allow.isEnabled(), `${at}: it can be allowed, and the end is above the buttons`, now);
      } else {
        // Slowly, a few pixels at a time: where the end stood in the last moment before it came on.
        const seen = await page.evaluate(async () => {
          const el = document.querySelector('.nt-scroll'), of = (s) => document.querySelector(s).getBoundingClientRect(), rest = () => new Promise((r) => { setTimeout(r, 260); });
          const under = () => of('[data-novie-end]').bottom - of('.nt-foot').top;
          // Its beginning first, then slowly to its end.
          const start = document.querySelector('[data-request-start]'); if (start) { el.scrollTop += start.getBoundingClientRect().top - el.getBoundingClientRect().top - 24; await rest(); await rest(); }
          el.scrollTop += under() - 100; await rest();
          let last = under();
          for (let i = 0; i < 120; i += 1) {
            if (!document.querySelector('[data-novie-more]')) return { on: true, last };
            last = under();
            const was = el.scrollTop; el.scrollTop += 8; await rest();
            if (el.scrollTop === was) { await rest(); return { on: !document.querySelector('[data-novie-more]'), last }; }
          }
          return { on: false, last };
        });
        await page.waitForFunction(() => !document.querySelector('[data-novie-allow]').disabled, null, { timeout: 2000 }).catch(() => {});
        check(seen.on && seen.last <= 11 && await allow.isEnabled(), `${at}: it comes on with the end above the buttons, not before`, seen);
      }
      if (h === 844) await page.screenshot({ path: path.join(OUT, `turned-${to.join('x')}-${how}.png`) });
      await page.locator('[data-novie-deny]').tap();
      n += 1;
      await page.setViewportSize({ width: w, height: h });
      await page.waitForFunction((k) => document.querySelectorAll('[data-novie-said]').length >= k && !document.querySelector('[data-novie-live]'), n, { timeout: 20000 });
    }
    // Seen is what stands there now. Read to the end, then something changes: the end has to be in view again.
    const row = () => page.evaluate(() => { const e = document.querySelector('[data-novie-end]').getBoundingClientRect(), f = document.querySelector('.nt-foot').getBoundingClientRect(), v = document.querySelector('.nt-scroll').getBoundingClientRect(); return { on: !document.querySelector('[data-novie-allow]').disabled, more: !!document.querySelector('[data-novie-more]'), inView: e.bottom <= f.top + 2 && e.top >= v.top - 1 && e.bottom <= v.bottom + 1 && (document.querySelector('[data-request-start]')?.getBoundingClientRect().top ?? v.top) >= v.top - 1 }; });
    const settled = async (what, want) => { await page.waitForTimeout(1300); const now = await row(); check(now.on === now.inView && now.more === !now.inView && (want === undefined || now.on === want), `seen, then ${what}: as it stands there`, now); };
    const read = async () => { await all(); check(await allow.isEnabled(), 'seen: all of it read, it can be allowed'); };
    const up = async () => { await page.locator('.nt-scroll').evaluate((el) => { el.scrollTop += (el.scrollTop > 900 ? -900 : 700); }); await page.waitForTimeout(900); const now = await row(); check(now.on && !now.more && !now.inView, 'seen: he scrolls away, and that takes nothing back', now); await past(); };
    /** Past all of it, so that the page says where her question is, and back to its end. */
    const past = async () => {
      const away = await page.locator('.nt-scroll').evaluate((el) => { const ask = el.querySelector('[data-novie-ask]').getBoundingClientRect(), v = el.getBoundingClientRect(); el.scrollTop += ask.top - v.bottom - 200; return el.scrollTop; });
      await page.waitForTimeout(900);
      const gone = { ...await row(), says: await page.locator('[data-novie-below="question"]').count() };
      check(gone.on && !gone.more && (away === 0 || gone.says === 1), 'seen: past all of it, and that takes nothing back', { away, ...gone });
      await page.locator('.nt-scroll').evaluate((el) => { el.scrollTop += 900; }); await page.waitForTimeout(600);
    };
    const letters = (px) => page.locator('[data-novie-ask] pre').evaluate((el, size) => { el.style.fontSize = size; }, px);
    await page.setViewportSize({ width: 390, height: 844 });
    await box.fill('#long please'); await page.locator('[data-novie-send]').tap();
    await page.locator('[data-novie-ask]').waitFor({ timeout: 10000 });
    await page.waitForTimeout(300);
    await read(); await up();
    await page.setViewportSize({ width: 844, height: 390 }); await settled('turned with its end out of view', false);
    await read(); await up();
    await letters('22px'); await settled('larger letters', false);
    await read();
    await page.setViewportSize({ width: 844, height: 300 }); await settled('the keyboard');
    await page.setViewportSize({ width: 390, height: 844 }); await letters('');
    await page.locator('[data-novie-deny]').tap(); n += 1;
    await page.waitForFunction((k) => document.querySelectorAll('[data-novie-said]').length >= k && !document.querySelector('[data-novie-live]'), n, { timeout: 20000 });
    // One that fits: he scrolls nothing. It goes off for half a second and never says that it goes on.
    await box.fill('#command please'); await page.locator('[data-novie-send]').tap();
    await page.locator('[data-novie-ask]').waitFor({ timeout: 10000 });
    await settled('nothing', true);
    await page.evaluate(() => { const was = []; window.qaSeen = was; const button = document.querySelector('[data-novie-allow]'); new MutationObserver(() => { was.push([button.disabled ? 'off' : 'on', Math.round(performance.now())]); }).observe(button, { attributes: true, attributeFilter: ['disabled'] }); new MutationObserver(() => { if (document.querySelector('[data-novie-more]')) was.push(['more', 0]); }).observe(document.querySelector('.nt-foot'), { childList: true, subtree: true }); });
    for (const [what, change] of [['the keyboard', () => page.setViewportSize({ width: 390, height: 600 })], ['the keyboard gone', () => page.setViewportSize({ width: 390, height: 844 })], ['a wider phone', () => page.setViewportSize({ width: 430, height: 932 })], ['larger letters', () => letters('18px')]]) {
      await page.evaluate(() => { window.qaSeen.length = 0; });
      await change(); await settled(`${what}, and it fits`, true);
      const was = await page.evaluate(() => window.qaSeen);
      check(was.every(([x]) => x !== 'more') && was.at(-1)?.[0] === 'on' && was.at(-1)[1] - was.at(-2)[1] >= 140, `seen, then ${what}, and it fits: off until it has stood still, no flicker`, was);
    }
    await page.locator('[data-novie-deny]').tap();
    // The keyboard is open when her long question comes. As on an iPhone it only takes room from what he sees, and the page hears of it through the visual viewport: a smaller
    // window would switch the low view on as well, and with the height alone the tab bar would stay. "It goes on below" is the page's own way to the answers, so they have to be
    // there afterwards. Looked at where they stand: a press by the script scrolls to them first.
    const keyboard = (px) => openKeyboard(page, px);
    for (const [w, h, left] of [[390, 844, 369], [393, 852, 369], [430, 932, 430], [375, 667, 287], [320, 568, 300]]) {
      const at = `${w}x${h}, the keyboard open, ${left} left`;
      await page.waitForFunction(() => !document.querySelector('[data-novie-live]') && !document.querySelector('[data-novie-ask]'), null, { timeout: 20000 });
      await page.setViewportSize({ width: w, height: h });
      await box.fill('#long please'); await page.locator('[data-novie-send]').tap();
      await page.locator('[data-novie-ask]').waitFor({ timeout: 10000 });
      await page.waitForTimeout(300);
      await box.focus();
      await keyboard(left);
      await page.waitForTimeout(500);
      // One that is off doesn't answer a touch, so there only its place counts.
      const reach = () => page.evaluate((seen) => { const answers = Object.fromEntries(['allow', 'deny'].map((name) => { const b = document.querySelector(`[data-novie-${name}]`), r = b.getBoundingClientRect(), there = r.top >= 0 && r.bottom <= seen; return [name, { there: there && (b.disabled || b.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))), on: !b.disabled, top: Math.round(r.top) }]; })); return { shell: document.querySelector('[data-shell]').getBoundingClientRect().height, ...answers }; }, left);
      const before = await reach();
      check(before.shell === left && before.deny.there && before.deny.on && !before.allow.on, `${at}: "Deny" is in reach`, before);
      await page.locator('[data-novie-more]').evaluate((b) => b.click());
      await page.waitForTimeout(700);
      const once = await reach();
      check(once.shell === left && once.deny.there && once.deny.on, `${at}: one press, and "Deny" is still in reach`, once);
      // Its beginning too, one press at a time: "Deny" is there after each of them.
      const denied = [];
      for (let i = 0; i < 3 && await allow.isDisabled(); i += 1) { await page.locator('[data-novie-more]').evaluate((b) => b.click()); await page.waitForTimeout(700); denied.push((await reach()).deny.there); }
      const after = await reach();
      check(after.shell === left && denied.every(Boolean) && after.deny.there && after.deny.on && after.allow.on && after.allow.there, `${at}: read to both ends, both can be pressed, and "Deny" could be all the time`, { denied, ...after });
      if (w === 390 || w === 320) await page.screenshot({ path: path.join(OUT, `keyboard-${w}.png`) });
      await page.evaluate(() => document.activeElement?.blur());
      await keyboard(0);
      await page.waitForTimeout(400);
      await page.locator('[data-novie-deny]').tap();
    }
    // The question is there when the page loads, with a longer talk above it, and he turns the phone and scrolls nothing. The talk gets shorter by more than the question
    // is long, so its end lies in view until the page has gone back to what he was reading: a moment that nobody sees.
    const words = 'she reads what stands here and goes on with it '.repeat(14);
    for (const [from, to] of [[[390, 844], [844, 390]], [[320, 568], [568, 320]], [[844, 390], [390, 844]]]) {
      const at = `there when the page loads, ${from.join('x')} to ${to.join('x')}, nothing scrolled`;
      await page.waitForFunction(() => !document.querySelector('[data-novie-live]') && !document.querySelector('[data-novie-ask]'), null, { timeout: 20000 });
      await door(base, { history: Array.from({ length: 40 }, (_, i) => ({ message: `m_${from[0]}_${i}`, at: new Date(Date.now() - (90 - i) * 60000).toISOString(), who: i % 2 ? 'novie' : 'him', text: words, cut: false, pictures: 0 })) });
      await page.setViewportSize({ width: 390, height: 844 });
      await box.fill('#long please'); await page.locator('[data-novie-send]').tap();
      await page.locator('[data-novie-ask]').waitFor({ timeout: 10000 });
      await page.setViewportSize({ width: from[0], height: from[1] });
      await page.reload();
      await page.locator('[data-novie-ask]').waitFor({ timeout: 15000 });
      await page.waitForTimeout(700);
      const before = await row();
      await page.setViewportSize({ width: to[0], height: to[1] });
      const on = await page.waitForFunction(() => !document.querySelector('[data-novie-allow]').disabled, null, { timeout: 1500 }).then(() => true, () => false);
      check(!before.on && !on && (await row()).more, `${at}: it stays off`, { before, now: await row() });
      await all();
      const read = await row();
      check(read.on, `${at}: all of it read, it comes on`, read);
      await page.setViewportSize({ width: 390, height: 844 });
      await page.locator('[data-novie-deny]').tap();
    }
  } catch (e) { check(false, `turned: ${String(e).split('\n')[0]}`); await ctx.pages()[0]?.screenshot({ path: path.join(OUT, 'turned-broken.png') }).catch(() => {}); } finally { await ctx.close(); child.kill(); }
}

/** A phone's keyboard, as an iPhone has it: it only takes room from what he sees. 0: gone. */
const openKeyboard = (page, px) => page.evaluate((left) => {
  const real = window.qaViewport ??= window.visualViewport, put = CSSStyleDeclaration.prototype.setProperty;
  window.qaLeft = left;
  if (!window.qaPut) { window.qaPut = put; CSSStyleDeclaration.prototype.setProperty = function (n, v, p) { return put.call(this, n, n === '--visible-viewport-height' && window.qaLeft ? `${window.qaLeft}px` : v, p); }; const mark = Element.prototype.toggleAttribute; /* the page's own script holds on to the real viewport, and would take the mark of a low one away again */ Element.prototype.toggleAttribute = function (n, on) { return mark.call(this, n, n === 'data-short-viewport' && window.qaLeft ? window.qaLeft <= 550 : on); }; }
  Object.defineProperty(window, 'visualViewport', { configurable: true, get: () => (window.qaLeft ? new Proxy(real, { get: (o, x) => (x === 'height' ? window.qaLeft : typeof o[x] === 'function' ? o[x].bind(o) : o[x]) }) : real) });
  document.documentElement.style.setProperty('--visible-viewport-height', `${left || innerHeight}px`);
  document.documentElement.toggleAttribute('data-short-viewport', (left || innerHeight) <= 550);
  real.dispatchEvent(new Event('resize')); window.dispatchEvent(new Event('resize')); window.dispatchEvent(new Event('noevia:viewport'));
}, px);
/** How much of the talk he sees: it runs on beneath the box. */
const talkSeen = (page) => page.evaluate(() => { const t = document.querySelector('.nt-scroll').getBoundingClientRect(), foot = document.querySelector('.nt .run-foot')?.getBoundingClientRect(); return Math.round(Math.min(t.bottom, foot?.top ?? t.bottom) - t.top); });

/** The line that stands for what waits, where there is least room: a phone on its side, a small one with its keyboard open, large letters, a low window of a computer. Whatever is
 *  open or written, the whole box stands above the tab bar or the keyboard and each of its buttons is one press away; and her question comes before the list. */
async function lowWaits(browser) {
  const SMALL = [[568, 320, 0], [320, 568, 300], [375, 667, 287], [390, 844, 369]], jobs = [];
  for (const locale of ['de-DE', 'fr-FR', 'en-GB']) for (const [w, h, left] of SMALL) jobs.push({ locale, w, h, left });
  for (const [w, h, left] of SMALL.slice(0, 3)) jobs.push({ locale: 'de-DE', w, h, left, big: true });
  jobs.push({ locale: 'en-GB', w: 1280, h: 540, left: 0, desk: true });
  const one = async ({ locale, w, h, left, big, desk }) => {
    const at = `waits, ${locale}, ${w}x${h}${left ? `, ${left} left by the keyboard` : ''}${big ? ', letters of 200 %' : ''}`, { child, base } = await stub(true);
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, colorScheme: 'dark', isMobile: !desk, hasTouch: !desk, reducedMotion: 'reduce', locale });
    try {
      await ctx.addInitScript(() => { Document.prototype.hasFocus = () => false; }); // this script presses the button
      if (big) await ctx.addInitScript(() => { document.addEventListener('DOMContentLoaded', () => { document.documentElement.style.fontSize = '200%'; }); });
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const page = await ctx.newPage(), press = (q) => (desk ? page.locator(q).first().click({ timeout: 4000 }) : page.locator(q).first().tap({ timeout: 4000 }));
      await page.goto(`${base}/#/agents`);
      await page.locator('[data-novie-unlock]').waitFor({ timeout: 20000 });
      await passkey(ctx, page, base);
      await page.locator('[data-novie-unlock]').click();
      const box = page.locator('[data-novie-box]');
      await box.waitFor({ timeout: 15000 });
      const send = (q) => page.locator(q).evaluate((b) => b.click());
      const see = () => page.evaluate((seen) => {
        const r = (q) => { const e = document.querySelector(q); return e && e.getClientRects().length ? e.getBoundingClientRect() : null; }, bar = r('.tabbar'), low = Math.min(seen || innerHeight, bar && bar.top > 0 ? bar.top : Infinity), high = r('.nt-bar')?.bottom ?? 0;
        const lost = [...document.querySelectorAll('.nt-box textarea, .nt-box button')].filter((e) => e.getClientRects().length).filter((e) => { const x = e.getBoundingClientRect(); return x.top < high - 1 || x.bottom > low + 1 || x.left < -1 || x.right > innerWidth + 1 || ![[0.5, 0.2], [0.5, 0.5], [0.5, 0.8]].every(([a, b]) => { const hit = document.elementFromPoint(x.left + x.width * a, x.top + x.height * b); return !hit || !low || e.contains(hit); }); }).map((e) => `${(e.getAttribute('aria-label') || e.textContent).trim().slice(0, 24)} ${Math.round(e.getBoundingClientRect().top)}-${Math.round(e.getBoundingClientRect().bottom)}`);
        const box = r('.nt-box'), list = r('[data-novie-queue]'), line = document.querySelector('[data-novie-waits-line]'), l = line?.getBoundingClientRect(), words = r('[data-novie-box]'), first = r('[data-novie-waits]'), talk = r('.nt-scroll'), foot = r('.nt .run-foot');
        return { low, box: [Math.round(box.top), Math.round(box.bottom)], lost, list: list ? [Math.round(list.top), Math.round(list.bottom)] : null, under: !!list && list.top < high - 1, his: first && list ? Math.round(Math.min(first.bottom, list.bottom) - Math.max(first.top, list.top)) : 0, open: line?.getAttribute('aria-expanded') ?? null, words: Math.round(words.width), beside: !!l && l.top < words.bottom && l.bottom > words.top, talk: Math.round(Math.min(talk.bottom, foot?.top ?? talk.bottom) - talk.top), ...(() => { const el = document.querySelector('.nt-scroll'); return { below: Math.round(el.scrollHeight - el.scrollTop - el.clientHeight), pill: document.querySelector('[data-novie-below]')?.dataset.novieBelow ?? null }; })() };
      }, left);
      const right = (x) => x.lost.length === 0 && x.box[1] <= x.low + 1 && !x.under;
      const shot = (name) => page.screenshot({ path: path.join(OUT, `low-${w}x${h}-${locale.slice(0, 2)}${big ? '-big' : ''}-${name}.png`) });
      await box.fill('#slow'); await send('[data-novie-send]');
      await page.locator('[data-novie-stop]:not([disabled])').waitFor({ timeout: 8000 });
      for (const [i, text] of ['Please look in the folder on the left as well', 'And then the letters'].entries()) { await box.fill(text); await send('[data-novie-send="later"]'); await page.waitForFunction((n) => document.querySelectorAll('[data-novie-waits="there"]').length === n, i + 1, { timeout: 8000 }); }
      if (left) { await box.focus(); await openKeyboard(page, left); }
      await page.waitForTimeout(400);
      const LONG = 'And one more thing that I would like to tell you before you go on with it, and it takes three lines on a phone. ';
      for (const [what, text] of [['nothing written', ''], ['a few words', 'And this'], ['three lines', LONG]]) {
        await box.fill(text); await page.waitForTimeout(250);
        const shut = await see();
        check(right(shut) && shut.open === 'false' && !shut.list, `${at}: ${what}, the list shut: the whole box is in reach`, shut);
        check(shut.below < 48 && !shut.pill, `${at}: ${what}: nobody has scrolled, and the talk is at its end`, shut);
        if (!big) check(shut.beside && shut.words >= 100, `${at}: ${what}: the line stands beside his words, and they have ${shut.words} px`, shut);
        if (!desk || what !== 'three lines') check(shut.talk >= (what === 'three lines' || big ? 0 : 48), `${at}: ${what}: ${shut.talk} px of the talk are left`, shut);
        if (what !== 'three lines') await shot(`shut-${text ? 'words' : 'empty'}`);
        await page.locator('[data-novie-waits-line]').evaluate((b) => b.click()); await page.waitForTimeout(300);
        const open = await see();
        check(right(open) && open.open === 'true' && open.his >= 28, `${at}: ${what}, the list open: his message is there, and the whole box is in reach`, open);
        if (desk) check(open.talk >= 48, `${at}: ${what}, the list open: ${open.talk} px of the talk are left`, open);
        await shot(`open-${what.replace(/ /g, '-')}`);
        await page.locator('[data-novie-waits-line]').evaluate((b) => b.click()); await page.waitForTimeout(200);
      }
      // One is taken back, the other one still waits: the list can be shut all the same, and what it says of itself is true.
      await box.fill(''); await page.locator('[data-novie-waits-line]').evaluate((b) => b.click()); await page.waitForTimeout(200);
      await page.locator('[data-novie-take-back]').last().evaluate((b) => { b.focus(); b.click(); });
      await page.locator('[data-novie-took-back]').waitFor({ state: 'attached', timeout: 8000 }); await page.waitForFunction(() => document.querySelectorAll('[data-novie-waits]').length === 1, null, { timeout: 8000 }); await page.waitForTimeout(200);
      check(await page.evaluate(() => document.activeElement !== document.body), `${at}: one taken back: the focus is somewhere`, await page.evaluate(() => document.activeElement?.outerHTML.slice(0, 90)));
      await page.locator('[data-novie-waits-line]').evaluate((b) => b.click()); await page.waitForTimeout(300);
      const after = { ...await see(), waits: await page.locator('[data-novie-waits]').first().isVisible() };
      check(after.open === 'false' && !after.waits && right(after), `${at}: one taken back, and he shuts the list: it is shut`, after);
      await shot('took-back');
      await page.evaluate(() => document.activeElement?.blur()); if (left) await openKeyboard(page, 0);
      await send('[data-novie-stop]');
      await page.waitForFunction(() => !document.querySelector('[data-novie-live]') && !document.querySelector('[data-novie-waits]'), null, { timeout: 25000 });

      // Her question, two that wait, and he had the list open.
      if (desk) return;
      await box.fill('#slow'); await send('[data-novie-send]'); await page.locator('[data-novie-stop]:not([disabled])').waitFor({ timeout: 8000 });
      await box.fill('#long tidy up'); await send('[data-novie-send="later"]'); await page.waitForFunction(() => document.querySelectorAll('[data-novie-waits="there"]').length === 1, null, { timeout: 8000 });
      await box.fill('And then the letters'); await send('[data-novie-send="later"]'); await page.waitForFunction(() => document.querySelectorAll('[data-novie-waits="there"]').length === 2, null, { timeout: 8000 });
      await box.fill('');
      if (left) { await box.focus(); await openKeyboard(page, left); await page.waitForTimeout(300); }
      await page.locator('[data-novie-waits-line]').evaluate((b) => b.click());
      await page.locator('[data-novie-ask]').waitFor({ timeout: 25000 }); await page.waitForTimeout(700);
      const asks = () => page.evaluate((seen) => { const foot = document.querySelector('.nt-foot').getBoundingClientRect(), view = document.querySelector('.nt-scroll').getBoundingClientRect(), bar = document.querySelector('.tabbar'), b = bar?.getClientRects().length ? bar.getBoundingClientRect().top : Infinity, low = Math.min(seen || innerHeight, b, view.bottom), d = document.querySelector('[data-novie-deny]'), r = d.getBoundingClientRect(); return { deny: [Math.round(r.top), Math.round(r.bottom)], low: Math.round(low), there: r.top >= view.top && r.bottom <= low + 1 && d.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)), on: !document.querySelector('[data-novie-allow]').disabled, view: Math.round(view.height), foot: Math.round(foot.height), waits: !!document.querySelector('[data-novie-waits]')?.getClientRects().length }; }, left);
      const steps = [await asks()];
      await shot('asks');
      for (let i = 0; i < 4 && !steps.at(-1).on && await page.locator('[data-novie-more]').count(); i += 1) { await page.locator('[data-novie-more]').evaluate((b) => b.click()); await page.waitForTimeout(750); steps.push(await asks()); }
      check(steps.every((x) => x.there && !x.waits), `${at}: she asks while the list is open: it folds, and "Deny" is there all the time`, steps);
      if (!big) check(steps.at(-1).on, `${at}: and read to both ends it can be allowed`, steps.at(-1));
    } catch (e) { check(false, `${at}: ${String(e).split('\n')[0]}`); await ctx.pages()[0]?.screenshot({ path: path.join(OUT, `low-${w}x${h}-${locale.slice(0, 2)}-broken.png`) }).catch(() => {}); } finally { await ctx.close(); child.kill(); }
  };
  await Promise.all(Array.from({ length: 4 }, async () => { while (jobs.length) await one(jobs.shift()); }));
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
      // The keyboard is open on an upright phone: as little room as on its side. One line in the box stands for what waits, in the longest words too.
      for (const width of [393, 320]) {
        await page.setViewportSize({ width, height: 852 });
        await page.waitForTimeout(200);
        await box.focus(); await openKeyboard(page, 425);
        await page.waitForTimeout(400);
        const seen = await page.evaluate(() => { const l = document.querySelector('[data-novie-waits-line]'), r = l.getBoundingClientRect(), b = document.querySelector('[data-novie-box]').getBoundingClientRect(); return { says: [...l.querySelectorAll('span')].find((x) => getComputedStyle(x).display !== 'none' && x.getBoundingClientRect().width > 2).textContent, cut: l.scrollWidth > l.clientWidth + 1, out: r.left < 0 || r.right > innerWidth, h: Math.round(r.height), words: Math.round(b.width), row: Math.abs(r.bottom - b.bottom) <= 1, list: Math.round(document.querySelector('[data-novie-queue]').getBoundingClientRect().height)  }; });
        seen.talk = await talkSeen(page);
        check(seen.says === (width <= 380 ? { 'en-GB': '1 waits', 'de-DE': '1 wartet' } : { 'en-GB': '1 message waits', 'de-DE': '1 Nachricht wartet' })[locale] && !seen.cut && !seen.out && seen.h >= 44 && seen.words >= 100 && seen.row && seen.list === 0 && seen.talk >= 84, `${locale} at ${width}, the keyboard open: one line stands for what waits, beside his words, and ${seen.talk} px of the talk are in view`, seen);
        await page.screenshot({ path: path.join(OUT, `narrow-${width}-${locale}-waits-line.png`) });
        await page.locator('[data-novie-waits-line]').evaluate((b) => b.click()); await page.waitForTimeout(300);
        const open = await page.evaluate(() => { const list = document.querySelector('[data-novie-queue]').getBoundingClientRect(), shell = document.querySelector('[data-shell]').getBoundingClientRect(), there = [...document.querySelectorAll('.nt-box button, [data-novie-box]')].filter((b) => b.getClientRects().length).every((b) => { const r = b.getBoundingClientRect(); return r.top >= 0 && r.bottom <= shell.bottom + 1 && b.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)); }); const first = document.querySelector('[data-novie-waits]').getBoundingClientRect(); return { list: Math.round(list.height), there, his: Math.round(Math.min(first.bottom, list.bottom) - Math.max(first.top, list.top)), name: document.querySelector('.nt-bar').getBoundingClientRect().bottom <= list.top }; });
        open.talk = await talkSeen(page);
        check(open.list >= 44 && open.his >= 28 && open.there && open.name && open.talk >= 28, `${locale} at ${width}, the keyboard open, the list too: his message stands first, a line of the talk is left, and the box and its buttons are in reach`, open);
        await page.screenshot({ path: path.join(OUT, `narrow-${width}-${locale}-waits-open.png`) });
        await page.locator('[data-novie-waits-line]').evaluate((b) => b.click()); await page.waitForTimeout(200);
        await page.evaluate(() => document.activeElement?.blur()); await openKeyboard(page, 0); await page.waitForTimeout(300);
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
    // QA_ONLY=first: only what she writes first.
    if (process.env.QA_ONLY === 'first') await writesFirst(browser);
    // QA_ONLY=tabs: only two tabs with a draft each.
    else if (process.env.QA_ONLY === 'tabs') await tabs(browser);
    // QA_ONLY=waits: only the line that stands for what waits, where there is least room.
    else if (process.env.QA_ONLY === 'waits') await lowWaits(browser);
    // QA_ONLY=still: only that nothing he reads moves when her line comes and goes.
    else if (process.env.QA_ONLY === 'still') await still(browser);
    // QA_ONLY=turned: only what "Allow once" does when the phone is turned, also against an older page.
    else if (process.env.QA_ONLY === 'turned') await turned(browser);
    else await Promise.all([off(browser), narrow(browser), elsewhere(browser), still(browser), writesFirst(browser), lowWaits(browser), tabs(browser), turned(browser), ...wanted.map(async (size) => { for (const scheme of ['dark', 'light']) await walk(browser, size, scheme); })]);
  } finally { await browser.close(); }
  console.log(`${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
