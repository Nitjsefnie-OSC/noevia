#!/usr/bin/env node
'use strict';
// "Add this device" to Novie with two real browsers against the made-up door: one that doesn't open her yet and one that does, each with a virtual passkey device of its own.
// The passkeys are really made and really signed. German on a phone of 320, a phone of 393 in the light, a computer of 1280.
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-add-device'));
const pw = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let passed = 0, failed = 0;
const check = (ok, label, detail = '') => { if (ok) passed += 1; else failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'} ${label}${detail ? `: ${detail}` : ''}`); };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitUp(base) {
  for (let i = 0; i < 120; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch { /* not yet */ } await wait(100); }
  throw new Error('stub server did not start');
}
const LARGE = { w: 1280, h: 800, locale: 'en-GB' }, SMALL = { w: 320, h: 568, locale: 'de-DE', phone: true }, GERMAN = { ...LARGE, locale: 'de-DE' }, LIGHT = { w: 393, h: 852, locale: 'en-GB', phone: true, light: true };

/** One browser of his: signed in, with a passkey device of its own. `key`: it opens her. */
async function device(browser, base, { w, h, locale, phone = false, light = false }, key) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, isMobile: phone, hasTouch: phone, colorScheme: light ? 'light' : 'dark', locale, reducedMotion: 'reduce', deviceScaleFactor: 2 });
  if (!(await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } })).ok()) throw new Error('login failed');
  await ctx.addInitScript((l) => {
    try { localStorage.setItem('noevia.v2.theme', JSON.stringify(l ? 'light' : 'dark')); } catch { /* no storage */ }
    if (window.PublicKeyCredential) window.PublicKeyCredential.getClientCapabilities = async () => ({ hybridTransport: true }); // a test machine has no radio for a phone, and says so
  }, light);
  const page = await ctx.newPage(), errors = [], heard = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('response', async (r) => { if (r.url().includes('/api/novie-tab/')) heard.push(await r.text().catch(() => '')); });
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  const put = (id, privateKey, more) => cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(id, 'base64url').toString('base64'), rpId: 'localhost', privateKey, signCount: 0, isResidentCredential: false, ...more } });
  if (key) await put(key.id, key.privateKey);
  const keys = async () => (await cdp.send('WebAuthn.getCredentials', { authenticatorId })).credentials;
  await ctx.request.put(`${base}/api/account/preferences`, { data: { locale } }).catch(() => {});
  return { ctx, page, errors, heard, put, keys, phone };
}
const open = async (page, base) => { await page.goto(`${base}/#/agents`); await page.locator('[data-novie-tab="open"], [data-novie-unlock]').first().waitFor({ timeout: 15000 }); };
const unlock = async (page) => { const b = page.locator('[data-novie-unlock]'); if (await b.count()) await b.click({ timeout: 3000 }).catch(() => {}); /* it may have gone by itself: the page asks once when it opens */ await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 10000 }); };
/** He comes back to the page: it looks at once. */
const back = (page) => page.evaluate(() => window.dispatchEvent(new Event('online')));
const layout = (page) => page.evaluate(() => {
  const seen = [...document.querySelectorAll('.nt button, .nt input')].filter((b) => b.getClientRects().length && !b.closest('.nt-stop')).map((b) => { const r = b.getBoundingClientRect(); return { what: (b.textContent || b.id).trim().slice(0, 24), h: Math.round(r.height), out: r.left < -1 || r.right > innerWidth + 1 }; });
  return { side: document.documentElement.scrollWidth - innerWidth, low: seen.filter((b) => b.h < 44), out: seen.filter((b) => b.out) };
});
async function looks(d, name) {
  const l = await layout(d.page);
  check(l.side <= 0 && !l.out.length, `${name}: nothing sideways`, JSON.stringify([l.side, l.out]));
  if (d.phone) check(!l.low.length, `${name}: every button is big enough for a finger`, JSON.stringify(l.low));
  fs.mkdirSync(OUT, { recursive: true });
  await d.page.screenshot({ path: path.join(OUT, `${name}.png`) });
}

async function withDoor(browser, name, run) {
  const port = takePort(), base = `http://localhost:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1' }, stdio: 'ignore' });
  const door = async (set) => (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(set ? { set } : {}) })).json();
  const all = [];
  try {
    await waitUp(base);
    const { key } = await door();
    const make = async (how, known) => { const d = await device(browser, base, how, known ? key : null); all.push(d); return d; };
    await run({ base, door, make });
    check(all.every((d) => !d.errors.length), `${name}: no page error`, all.flatMap((d) => d.errors).join(' | '));
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); for (const [i, d] of all.entries()) await d.page.screenshot({ path: path.join(OUT, `${name}-broken-${i}.png`) }).catch(() => {}); } finally { for (const d of all) await d.ctx.close().catch(() => {}); child.kill(); }
}
/** He types it, as fast as a quick hand does. A press counts only on a button that could be pressed for half a second (use-armed.ts); six digits take longer than that. */
const typeNumber = async (page, number) => {
  await page.locator('[data-novie-new-yes]:enabled').waitFor({ timeout: 8000 });
  await page.locator('[data-novie-new-number]').fill('');
  await page.locator('[data-novie-new-number]').pressSequentially(number, { delay: 110 });
};
/** The whole card can be seen without scrolling, "No" too. */
const cardFits = (page) => page.evaluate(() => { const c = (document.querySelector('.nt-over-list') ?? document.querySelector('.nt-new-key')); return c.scrollHeight - c.clientHeight; });
/** Every pixel of "No" can be pressed: nothing cuts it off or lies over it. */
const wholeNo = (page) => page.evaluate(() => {
  const b = document.querySelector('[data-novie-new-no]'), r = b.getBoundingClientRect(), c = (document.querySelector('.nt-over-list') ?? document.querySelector('.nt-new-key')).getBoundingClientRect();
  const there = (x, y) => b.contains(document.elementFromPoint(x, y)), mid = (r.left + r.right) / 2;
  return r.top >= c.top && r.bottom <= c.bottom + 0.5 && there(mid, r.top + 2) && there(mid, r.bottom - 2) && there(r.left + r.height / 2, r.top + r.height / 2) && there(r.right - r.height / 2, r.top + r.height / 2);
});
/** The new device up to its number. */
async function ask(fresh, base) {
  await open(fresh.page, base);
  if (!(await fresh.page.locator('[data-novie-add]').count())) await fresh.page.locator('[data-novie-unlock]').click().catch(() => {});
  await fresh.page.locator('[data-novie-add]').waitFor({ timeout: 15000 });
  await fresh.page.locator('[data-novie-add]').click();
  await fresh.page.locator('[data-novie-number]').waitFor({ timeout: 10000 });
  return (await fresh.page.locator('[data-novie-number]').innerText()).replace(/\s/g, '');
}
const wrongOf = (number) => (number === '111111' ? '222222' : '111111');

const whole = (name, newHow, knownHow) => async (browser) => withDoor(browser, name, async ({ base, door, make }) => {
  const known = await make(knownHow, true), fresh = await make(newHow);
  // The passkey with which this device signs in to Noevia: it must still be there afterwards.
  const { generateKeyPairSync } = require('node:crypto');
  const own = generateKeyPairSync('ec', { namedCurve: 'P-256' }).privateKey.export({ type: 'pkcs8', format: 'der' }).toString('base64');
  await fresh.put(Buffer.from('noevia-sign-in-0').toString('base64url'), own, { isResidentCredential: true, userHandle: Buffer.from('qa-user').toString('base64') });
  await open(known.page, base); await unlock(known.page);
  const number = await ask(fresh, base);
  check(/^\d{6}$/.test(number), `${name}: the new device shows six digits`);
  const size = await fresh.page.locator('[data-novie-number]').evaluate((e) => parseFloat(getComputedStyle(e).fontSize));
  check(size >= 40, `${name}: large`, String(size));
  await fresh.page.locator('.nt-adding').scrollIntoViewIfNeeded();
  await looks(fresh, `${name}-new-number`);

  await back(known.page);
  const card = known.page.locator('[data-novie-new-device]'), box = known.page.locator('[data-novie-new-number]');
  await card.waitFor({ timeout: 10000 });
  check(await box.inputValue() === '' && !(await known.page.content()).includes(number) && !known.heard.join('').includes(number), `${name}: the other one never gets the number, and nothing is filled in`);
  const says = await card.innerText(), de = knownHow.locale === 'de-DE', name5 = (await card.locator('bdi').innerText());
  check(says.includes(de ? `Du fügst einen neuen Schlüssel „${name5}“ hinzu.` : `You are adding a new key “${name5}”.`), `${name}: it says that a key is added, and which`);
  check((de ? /fragt Novie nie nach einer Zahl\..*„Nein, das bin ich nicht“/ : /never asks for a number\..*“No, that isn’t me”/).test(says) && says.includes(await known.page.locator('[data-novie-new-no]').innerText()), `${name}: and that unlocking never asks for a number`);
  const cut = await cardFits(known.page); check(cut <= 1, `${name}: the whole card is in view, "No" too`, String(cut));
  await looks(known, `${name}-known-card`);
  await typeNumber(known.page, wrongOf(number)); await known.page.locator('[data-novie-new-yes]').click();
  await known.page.waitForFunction(() => /2/.test(document.querySelector('[data-novie-new-device] [role="alert"]')?.textContent ?? ''), null, { timeout: 8000 });
  check((await door()).touches === 1, `${name}: a wrong number gets no touch`);
  { const [over, no] = [await cardFits(known.page), await wholeNo(known.page)]; check(over <= 1 && no, `${name}: after a wrong number "No" is wholly in view, without scrolling`, String(over)); }
  await looks(known, `${name}-known-wrong`);
  // By keyboard, and quick: the box has the focus again, the number with a space in it, Enter at once.
  check(await box.evaluate((e) => e === document.activeElement), `${name}: the box is ready for the next try`);
  await known.page.keyboard.type(`${number.slice(0, 3)} ${number.slice(3)}`, { delay: 110 }); await known.page.keyboard.press('Enter');
  await known.page.locator('[data-novie-key-added]').waitFor({ timeout: 10000 });
  await looks(known, `${name}-known-added`);

  await fresh.page.locator('[data-novie-adding="added"]').waitFor({ timeout: 10000 });
  await looks(fresh, `${name}-new-added`);
  await unlock(fresh.page);
  check(true, `${name}: the new device opens her with a touch of its own`);
  await fresh.page.locator('[data-novie-key-added]').waitFor({ timeout: 8000 });
  check(true, `${name}: and says too that a key was added`);
  const keys = await fresh.keys();
  check(keys.length === 2 && keys.some((k) => Buffer.from(k.credentialId, 'base64').toString() === 'noevia-sign-in-0'), `${name}: its sign-in passkey is still there`, String(keys.length));
  await fresh.page.locator('[data-novie-key-read]').click();
  await back(known.page); await known.page.locator('[data-novie-key-added]').waitFor({ state: 'detached', timeout: 8000 });
  check(true, `${name}: read on one device, it is gone on the other`);
  const menu = known.page.locator('[data-menu-button]');
  if (known.phone && await menu.count()) await menu.first().click();
  await known.page.locator('.nav-i', { hasText: knownHow.locale === 'de-DE' ? 'Was sie öffnet' : 'What opens her' }).click();
  await known.page.locator('[data-novie-keys]').waitFor({ timeout: 8000 });
  check(await known.page.locator('[data-novie-keys] li').count() === 2, `${name}: the list holds both keys`);
  await known.page.waitForTimeout(300);
  await looks(known, `${name}-known-list`);
  const heard = (await door()).heard.filter((x) => x.do === 'add_key');
  check(heard.filter((x) => x.step === 'answer').length === 1 && heard.every((x) => ['ask', 'wait', 'drop'].includes(x.step) === !x.pass), `${name}: one touch, and only what needs her unlock carries it`);
});

const CASES = [
  whole('phone-de', SMALL, GERMAN), whole('computer', GERMAN, SMALL), whole('light', LIGHT, LIGHT),
  // A phone held sideways: the card is higher than the view, so it scrolls in itself. "Add" waits until its end was in view, "No" is one move away, and all of it works.
  (browser) => withDoor(browser, 'sideways', async ({ base, door, make }) => {
    const known = await make({ w: 568, h: 320, locale: 'de-DE', phone: true }, true), fresh = await make({ w: 568, h: 320, locale: 'de-DE', phone: true });
    await open(known.page, base); await unlock(known.page);
    // She is answering: her Stop must stay in reach beside the card.
    await known.page.locator('[data-novie-box]').fill('#tillstop'); await known.page.locator('[data-novie-send]').click(); await known.page.locator('[data-novie-stop]:enabled').waitFor({ timeout: 8000 });
    const number = await ask(fresh, base);
    const seen = await fresh.page.evaluate(() => { const n = document.querySelector('[data-novie-number]').getBoundingClientRect(); return n.top >= 0 && n.bottom <= innerHeight && document.elementFromPoint(n.left + n.width / 2, n.top + n.height / 2)?.closest('.nt-adding') !== null; });
    check(seen, 'sideways: the number is in view'); await looks(fresh, 'sideways-new-number');
    await known.page.reload(); const card = known.page.locator('[data-novie-new-device]'); await card.waitFor({ timeout: 10000 });
    const stop = known.page.locator('[data-novie-stop]:enabled'); await stop.waitFor({ timeout: 8000 });
    const free = await stop.evaluate((b) => { const r = b.getBoundingClientRect(); return b.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2)); });
    check(free, 'sideways: while she answers, Stop is in reach beside the card'); await looks(known, 'sideways-known-stop');
    await stop.click(); await known.page.locator('[data-novie-stop]').waitFor({ state: 'detached', timeout: 10000 }); await known.page.waitForTimeout(500);
    check(!(await known.page.locator('[data-novie-box]').isVisible()), 'sideways: when she has stopped, the message box makes way for the card');
    const room = await known.page.evaluate(() => Math.round((document.querySelector('.nt-over-list') ?? document.querySelector('.nt-new-key')).getBoundingClientRect().height));
    check(room >= 120, 'sideways: there is room to read the card', String(room)); await looks(known, 'sideways-known-card');
    const early = await known.page.evaluate(() => { const c = (document.querySelector('.nt-over-list') ?? document.querySelector('.nt-new-key')).getBoundingClientRect(), e = document.querySelector('[data-novie-new-device] [data-request-end]').getBoundingClientRect(); return e.bottom > c.bottom + 1 && !document.querySelector('[data-novie-new-yes]').disabled; });
    check(!early, 'sideways: not to be added before the end of its words was in view');
    await known.page.locator('[data-novie-new-no]').scrollIntoViewIfNeeded(); check(await wholeNo(known.page), 'sideways: "No" is one move away');
    await looks(known, 'sideways-known-end');
    await typeNumber(known.page, number); await looks(known, 'sideways-known-typed'); await known.page.locator('[data-novie-new-yes]').click();
    await fresh.page.locator('[data-novie-adding="added"]').waitFor({ timeout: 10000 }); await unlock(fresh.page);
    check((await door()).heard.filter((x) => x.do === 'add_key' && x.step === 'answer').length === 1, 'sideways: added, and it opens her');
  }),
  // He has a list of theirs open, which lies over the whole page on a phone: the card stands on it, and the list is as he left it afterwards.
  ...[['list-320', SMALL], ['list-393', LIGHT], ['list-sideways', { w: 568, h: 320, locale: 'de-DE', phone: true }], ['list-computer', LARGE]].map(([name, how]) => (browser) => withDoor(browser, name, async ({ base, door, make }) => {
    const known = await make(how, true), fresh = await make(how), page = known.page;
    await open(page, base); await unlock(page);
    await page.locator('[data-novie-box]').fill('#list Garden shed'); await page.locator('[data-novie-send]').click();
    const tile = page.locator('[data-novie-thing-card]').first(); await tile.waitFor({ timeout: 15000 }); await page.locator('[data-novie-stop]').waitFor({ state: 'detached', timeout: 15000 }); await tile.click();
    const pane = page.locator('[data-novie-thing-pane]'); await pane.waitFor({ timeout: 8000 });
    await pane.locator('[data-novie-thing-add]').first().fill('Half a thought');
    const number = await ask(fresh, base);
    await back(page); const card = page.locator('[data-novie-new-device]'); await card.waitFor({ timeout: 10000 }); await page.waitForTimeout(500);
    const [inside, room] = await page.evaluate(() => { const k = (document.querySelector('.nt-over-list') ?? document.querySelector('.nt-new-key')), r = k.getBoundingClientRect(), at = document.elementFromPoint(r.left + r.width / 2, r.top + 20); return [k.contains(at), Math.round(r.height)]; });
    check(await card.count() === 1 && inside && room >= 120, `${name}: the card lies over nothing and under nothing`, String(room));
    if (how.h > 700) check(await pane.locator('[data-novie-thing-item]').first().isVisible(), `${name}: with room for it, the list is still to be seen`);
    await looks(known, `${name}-card`);
    if (how.h > 400) check((await cardFits(page)) <= 1 && await wholeNo(page), `${name}: all of it is in view, "No" too`, String(await cardFits(page)));
    else { await page.locator('[data-novie-new-no]').scrollIntoViewIfNeeded(); check(await wholeNo(page), `${name}: "No" is one move away`); }
    await typeNumber(page, number); await page.locator('[data-novie-new-yes]').click();
    const told = page.locator('[data-novie-key-added]'); await told.waitFor({ timeout: 10000 }); await looks(known, `${name}-added`);
    await page.locator('[data-novie-key-read]').click(); await told.waitFor({ state: 'detached', timeout: 8000 });
    check(await pane.isVisible() && await pane.locator('[data-novie-thing-add]').first().inputValue() === 'Half a thought', `${name}: the list is still open, with what he was typing`);
    await fresh.page.locator('[data-novie-adding="added"]').waitFor({ timeout: 10000 });
    check((await door()).heard.filter((x) => x.do === 'add_key' && x.step === 'answer').length === 1, `${name}: and the device was added`);
  })),
  // She asks for permission and a new device asks to be added, both while a list is open: hers first, the device after it, never both and never neither.
  (browser) => withDoor(browser, 'both', async ({ base, door, make }) => {
    const known = await make(SMALL, true), fresh = await make(SMALL), page = known.page, say = async (words) => { await page.locator('[data-novie-box]').fill(words); await page.locator('[data-novie-send]').click(); };
    await open(page, base); await unlock(page); await say('#list Garden shed');
    const tile = page.locator('[data-novie-thing-card]').first(); await tile.waitFor({ timeout: 15000 }); await page.locator('[data-novie-stop]').waitFor({ state: 'detached', timeout: 15000 });
    await say('#command'); await page.locator('[data-novie-ask]').waitFor({ timeout: 10000 });
    const number = await ask(fresh, base); await page.reload();
    await page.locator('[data-novie-ask]').waitFor({ timeout: 15000 }); await tile.click(); await page.locator('[data-novie-thing-pane]').waitFor({ timeout: 8000 }); await page.waitForTimeout(700);
    const there = () => page.evaluate(() => ['ask', 'new-device'].map((n) => document.querySelectorAll(`.nt-thing-sheet [data-novie-${n}]`).length + 10 * document.querySelectorAll(`.nt [data-novie-${n}]`).length).join());
    check(await there() === '1,0', 'both: her question comes first, on the list', await there()); await looks(known, 'both-hers');
    await page.locator('[data-novie-deny]').click(); await page.locator('[data-novie-new-device]').waitFor({ timeout: 10000 }); await page.waitForTimeout(500);
    check(await there() === '0,1' && await wholeNo(page), 'both: then the device, whole', await there()); await looks(known, 'both-device');
    await typeNumber(page, number); await page.locator('[data-novie-new-yes]').click(); await fresh.page.locator('[data-novie-adding="added"]').waitFor({ timeout: 10000 });
    check((await door()).heard.filter((x) => x.do === 'approval' && x.choice === 'deny').length === 1, 'both: each was answered for itself');
  }),
  (browser) => withDoor(browser, 'no', async ({ base, make }) => {
    const known = await make(LARGE, true), fresh = await make(SMALL);
    await open(known.page, base); await unlock(known.page);
    const number = await ask(fresh, base);
    await back(known.page); await known.page.locator('[data-novie-new-no]').waitFor({ timeout: 10000 }); await known.page.waitForTimeout(600); await known.page.locator('[data-novie-new-no]').click();
    await fresh.page.locator('[data-novie-adding="refused"]').waitFor({ timeout: 10000 });
    check(await known.page.locator('[data-novie-new-device]').count() === 0, 'no: one press, and the new device says so');
    await looks(fresh, 'no-new');
    // Again, and three wrong numbers.
    await fresh.page.locator('[data-novie-add]').click(); await fresh.page.locator('[data-novie-number]').waitFor({ timeout: 10000 });
    const second = (await fresh.page.locator('[data-novie-number]').innerText()).replace(/\s/g, '');
    check(second.length === 6 && number.length === 6, 'no: it can ask again');
    await back(known.page); const box = known.page.locator('[data-novie-new-number]'); await box.waitFor({ timeout: 10000 });
    for (let i = 0; i < 3; i += 1) { await typeNumber(known.page, wrongOf(second)); await known.page.locator('[data-novie-new-yes]').click(); await known.page.waitForTimeout(300); }
    await known.page.locator('[data-novie-new-over]').waitFor({ timeout: 8000 });
    check(/15/.test(await known.page.locator('[data-novie-new-over]').innerText()), 'locked: three wrong numbers end it, with the time');
    await looks(known, 'locked-known');
    await fresh.page.locator('[data-novie-adding="refused"]').waitFor({ timeout: 10000 }); await fresh.page.locator('[data-novie-add]').click();
    await fresh.page.waitForFunction(() => /15/.test(document.querySelector('[data-novie-adding] [role="alert"]')?.textContent ?? ''), null, { timeout: 10000 });
    check(true, 'locked: the new device says for how long');
    await looks(fresh, 'locked-new');
  }),
  (browser) => withDoor(browser, 'older', async ({ base, door, make }) => {
    await door({ older: 'keys' });
    const known = await make(LARGE, true), fresh = await make(SMALL);
    await open(known.page, base); await unlock(known.page);
    await open(fresh.page, base);
    if (!(await fresh.page.locator('[data-novie-key]').count())) await fresh.page.locator('[data-novie-unlock]').click().catch(() => {});
    await fresh.page.locator('[data-novie-key]').waitFor({ timeout: 15000 }); await fresh.page.waitForTimeout(1500);
    check(await fresh.page.locator('[data-novie-add]').count() === 0, 'older: a door that can’t add keys offers nothing on the new device');
    check(await known.page.locator('.nav-i', { hasText: 'What opens her' }).count() === 0, 'older: and nothing in her menu');
  }),
];

/** The two sentences in every language, from a card of its own each: said, whole, and with the name in them. */
const LANGUAGES = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
CASES.push((browser) => withDoor(browser, 'languages', async ({ base, door, make }) => {
  const known = await make(SMALL, true), fresh = await make(SMALL), seen = new Set();
  await open(known.page, base); await unlock(known.page);
  // The lock screen of the new device first: the phone stands above "Add this device", so that it is tried first.
  for (const locale of LANGUAGES) {
    await fresh.ctx.request.put(`${base}/api/account/preferences`, { data: { locale } });
    await fresh.page.goto('about:blank'); await open(fresh.page, base);
    const phone = fresh.page.locator('[data-novie-phone]'), add = fresh.page.locator('[data-novie-add]');
    await fresh.page.waitForTimeout(400);
    if (!(await add.count())) await fresh.page.locator('[data-novie-unlock]').click().catch(() => {});
    await phone.waitFor({ timeout: 15000 }); await add.waitFor({ timeout: 15000 });
    await add.scrollIntoViewIfNeeded();
    const [p, a, l] = [await phone.boundingBox(), await add.boundingBox(), await layout(fresh.page)], words = [await phone.innerText(), await add.innerText()];
    const inOrder = await fresh.page.evaluate(() => !!(document.querySelector('[data-novie-phone]').compareDocumentPosition(document.querySelector('[data-novie-add]')) & 4));
    check(p.y + p.height <= a.y && inOrder && !seen.has(words[1]), `languages: ${locale}, "${words[0]}" stands above "${words[1]}"`, `${Math.round(p.y)} < ${Math.round(a.y)}`);
    check(l.side <= 0 && !l.out.length && !l.low.length, `languages: ${locale}, the lock screen fits`, JSON.stringify(l));
    seen.add(words[1]);
    await fresh.page.screenshot({ path: path.join(OUT, `lock-${locale}.png`) });
  }
  // Wrong numbers count for no time at all here, so each language can show the line for one.
  seen.clear(); await door({ lockMs: 1 }); const number = await ask(fresh, base);
  for (const locale of LANGUAGES) {
    await known.ctx.request.put(`${base}/api/account/preferences`, { data: { locale } });
    await known.page.reload();
    const card = known.page.locator('[data-novie-new-device]'); await card.waitFor({ timeout: 15000 });
    await known.page.waitForFunction((l) => document.documentElement.lang === l, locale, { timeout: 8000 }).catch(() => {}); await known.page.waitForTimeout(400);
    const [key, only, no, bdi] = [await card.locator('[data-novie-new-key]').innerText(), await card.locator('[data-novie-new-only]').innerText(), await card.locator('[data-novie-new-no]').innerText(), await card.locator('bdi').innerText()];
    const cut = await cardFits(known.page), l = await layout(known.page);
    check(!!bdi && key.includes(bdi) && only.includes(no) && !seen.has(only), `languages: ${locale} says both, and names the button that is there`, only.slice(0, 50));
    check(l.side <= 0 && !l.out.length && !l.low.length, `languages: ${locale}, nothing sideways or too small`, JSON.stringify(l));
    check(cut <= 1, `languages: ${locale}, the whole card is in view, "No" too`, String(cut));
    await typeNumber(known.page, wrongOf(number)); await card.locator('[data-novie-new-yes]').click();
    await known.page.waitForFunction(() => document.querySelector('[data-novie-new-device] [role="alert"]').textContent, null, { timeout: 5000 });
    const over = await cardFits(known.page);
    check(over <= 1 && await wholeNo(known.page), `languages: ${locale}, "No" is wholly in view beside what was wrong`, String(over));
    seen.add(only);
    await known.page.screenshot({ path: path.join(OUT, `card-${locale}.png`) });
  }
  check(seen.size === LANGUAGES.length && (await door()).touches === 1, 'languages: nine of them, and nothing was touched');
}));

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}`); process.exit(1); }
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(CASES.map((c) => c(browser))); } finally { await browser.close(); }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`); process.exit(failed ? 1 : 0);
})();
