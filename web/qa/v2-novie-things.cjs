#!/usr/bin/env node
'use strict';
// Live things on Novie's page (Release 1: tick list, Section 15) in a real browser, with the made-up door only.
// 320-de-black (phone sheet), 393-light (phone sheet), 1280-black & 1280-light (side pane beside chat):
// plays him + her changing the list, one step back <-> step forward again, two at once (409 changed),
// open lists in left rail / phone menu (including a list under no message), keyboard, and planted faults
// (HTML/URL/script plain text S1, unknown part refused, >64 KB refused, locked refused).
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-things'));
const pw = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

let passed = 0;
let failed = 0;
const check = (ok, label, detail = '') => {
  if (ok) { passed += 1; console.log(`PASS ${label}${detail ? `: ${detail}` : ''}`); }
  else { failed += 1; console.log(`FAIL ${label}${detail ? `: ${detail}` : ''}`); }
};

const wait = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitUp(base) {
  for (let i = 0; i < 120; i += 1) {
    try { if ((await fetch(`${base}/api/ready`)).status < 500) return; } catch {}
    await wait(100);
  }
  throw new Error('stub server did not start');
}

async function doorApi(base, set) {
  const res = await fetch(`${base}/api/qa-novie-tab`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(set ? { set } : {}),
  });
  return res.json();
}

async function addPasskey(ctx, page, base) {
  const { key } = await doorApi(base);
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true },
  });
  await cdp.send('WebAuthn.addCredential', {
    authenticatorId,
    credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 },
  });
}

async function setLanguage(ctx, base, locale) {
  await ctx.request.put(`${base}/api/account/preferences`, { data: { locale } }).catch(() => {});
}

const CASES = [
  { name: '320-de-black', w: 320, h: 640, locale: 'de-DE', phone: true },
  { name: '393-light', w: 393, h: 852, locale: 'en-GB', phone: true, light: true },
  { name: '1280-black', w: 1280, h: 800, locale: 'en-GB' },
  { name: '1280-light', w: 1280, h: 800, locale: 'en-GB', light: true },
];

async function one(browser, { name, w, h, locale, phone = false, light = false }) {
  const port = takePort(), base = `http://localhost:${port}`;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1' }, stdio: 'ignore' });
  try {
    await waitUp(base);
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, isMobile: phone, hasTouch: phone, colorScheme: light ? 'light' : 'dark', locale, reducedMotion: 'reduce', deviceScaleFactor: 2 });
    const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    if (!login.ok()) throw new Error(`login failed: ${login.status()}`);
    await setLanguage(ctx, base, locale);
    const page = await ctx.newPage(), elsewhere = [], errors = [];
    page.on('request', (r) => { if (!r.url().startsWith(base) && !/^(data|blob):/.test(r.url())) elsewhere.push(r.url()); });
    page.on('pageerror', (e) => errors.push(e.message));
    await ctx.addInitScript((l) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(l ? 'light' : 'dark')); if (!l) localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true })); } catch { /* no storage */ } }, light);
    await addPasskey(ctx, page, base);

    // Planted fault: without unlock, /api/novie-tab/things and /thing are refused with 423 locked.
    const lockedRes = await ctx.request.get(`${base}/api/novie-tab/things`);
    check(lockedRes.status() === 423, `${name}: locked things refused`, `status ${lockedRes.status()}`);

    await page.goto(`${base}/#/agents`);
    await page.locator('[data-novie-tab="open"], [data-novie-unlock]').first().waitFor({ timeout: 15000 });
    if (await page.locator('[data-novie-tab="open"]').count() === 0) await page.locator('[data-novie-unlock]').click().catch(() => {});
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 15000 });

    const say = async (words) => {
      const box = page.locator('[data-novie-tab] textarea');
      await box.fill(words);
      await page.keyboard.press(phone ? 'Control+Enter' : 'Enter');
      if (await box.inputValue()) await page.locator('[data-novie-tab] [data-novie-send], [data-novie-tab] button[type=submit]').first().click();
    };
    const shot = async (n) => { fs.mkdirSync(OUT, { recursive: true }); await page.screenshot({ path: path.join(OUT, `${name}-${n}.png`) }); };
    const noOverflow = async (what) => {
      const over = await page.evaluate(() => Math.round(document.documentElement.scrollWidth - innerWidth));
      check(over <= 0, `${name}: ${what}: no sideways overflow`, String(over));
    };

    // Also open one thing under NO chat message (simulates a list made in T3 / her own round).
    await doorApi(base, {
      openThing: {
        id: 'h_errands001',
        title: 'Weekend errands',
        values: { items: [{ text: 'Pick up seed packets', done: false }, { text: 'Water basil', done: true }] },
      },
    });

    // 1. Ask Novie for a tick list -> small card appears under her message.
    await say('#list Garden shed');
    const card = page.locator('[data-novie-thing-card]').first();
    await card.waitFor({ timeout: 15000 });
    const cardBox = await card.boundingBox();
    check(cardBox && cardBox.height >= 44, `${name}: card meets 44px tap target`, `${Math.round(cardBox?.height ?? 0)}px`);
    await noOverflow('card');
    await shot('1-card');

    // 2. Open the list -> side pane on 1280 (chat stays usable), sheet on phone (320 / 393).
    await card.click();
    const expectedPane = phone ? 'sheet' : 'side';
    const pane = page.locator(`[data-novie-thing-pane="${expectedPane}"]`);
    await pane.waitFor({ timeout: 8000 });
    await page.waitForTimeout(250);
    check(await pane.isVisible(), `${name}: opens as ${expectedPane}`);
    if (!light) {
      const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
      check(bg === 'rgb(0, 0, 0)', `${name}: true black stays black`, bg);
    }
    const firstItem = pane.locator('[data-novie-thing-item="1"]');
    const itemBox = await firstItem.boundingBox();
    check(itemBox && itemBox.height >= 44, `${name}: list item meets 44px tap target`, `${Math.round(itemBox?.height ?? 0)}px`);
    await noOverflow('open');

    // 3. Him ticks an item and adds one at the end (including a multi-sign ZWJ emoji).
    await firstItem.click();
    await page.waitForFunction(() => document.querySelector('[data-novie-thing-item="1"]')?.getAttribute('aria-checked') === 'true', null, { timeout: 5000 });
    const addInput = pane.locator('[data-novie-thing-add="items"]');
    await addInput.fill('Wood glue 🍋‍🟩');
    await addInput.press('Enter');
    await page.waitForFunction(() => [...document.querySelectorAll('[data-novie-thing-item]')].some((e) => e.textContent.includes('Wood glue 🍋‍🟩')), null, { timeout: 8000 });
    await page.waitForTimeout(350);
    await shot('2-edited');

    // 4. Novie adds an item concurrently (shown live via 2 s poll, with "Added by Novie" highlight).
    const { things: doorThings } = await doorApi(base);
    const shed = doorThings.find((x) => x.look.title === 'Garden shed');
    await doorApi(base, {
      herThingEdit: {
        thing: shed.thing,
        values: { items: [...shed.values.items, { text: 'Roof felt, 5 m', done: false }] },
      },
    });
    await page.waitForFunction(() => [...document.querySelectorAll('[data-novie-thing-item]')].some((e) => e.textContent.includes('Roof felt, 5 m')), null, { timeout: 8000 });
    const freshHer = pane.locator('[data-novie-thing-item][data-fresh="her"]');
    check(await freshHer.count() === 1, `${name}: Novie change highlighted with fresh=her`);
    await shot('3-novie-added');

    // 5. One step back -> button becomes "Step forward again" -> pressing twice returns to where it was.
    const backBtn = pane.locator('[data-novie-thing-back]');
    await backBtn.waitFor({ timeout: 5000 });
    check(await backBtn.getAttribute('data-novie-thing-back') === 'back', `${name}: shows One step back`);
    await backBtn.click();
    await page.waitForFunction(() => document.querySelector('[data-novie-thing-back]')?.getAttribute('data-novie-thing-back') === 'forward', null, { timeout: 8000 });
    check(await pane.locator('[data-novie-thing-item]').count() === 6, `${name}: step back removed her last addition`);
    await pane.locator('[data-novie-thing-back="forward"]').click();
    await page.waitForFunction(() => document.querySelector('[data-novie-thing-back]')?.getAttribute('data-novie-thing-back') === 'back', null, { timeout: 8000 });
    check(await pane.locator('[data-novie-thing-item]').count() === 7, `${name}: step forward restored it`);

    // 6. Two at once (409 changed): Novie changes right before his debounced save -> conflict banner + repeat!
    await pane.locator('[data-novie-thing-item="2"]').click(); // queued (250ms debounce)
    const afterBefore = (await doorApi(base)).things.find((x) => x.thing === shed.thing);
    await doorApi(base, {
      herThingEdit: {
        thing: shed.thing,
        values: { items: [...afterBefore.values.items, { text: 'Sandpaper', done: false }] },
      },
    });
    const conflict = pane.locator('[data-novie-thing-conflict]');
    await conflict.waitFor({ timeout: 8000 });
    check(await conflict.isVisible(), `${name}: two-at-once conflict banner shown`);
    await noOverflow('conflict');
    await shot('4-conflict');
    await pane.locator('[data-novie-thing-repeat]').click();
    await conflict.waitFor({ state: 'detached', timeout: 8000 });
    check(await pane.locator('[data-novie-thing-item="2"]').getAttribute('aria-checked') === 'true', `${name}: conflict repeat re-applied his tick`);

    // On desktop, verify chat stays usable beside the open pane, keyboard Space toggles, and Escape closes.
    if (!phone) {
      check(await page.locator('[data-novie-box]').isVisible(), `${name}: chat composer stays usable beside pane`);
      const kItem = pane.locator('[data-novie-thing-item="3"]');
      await kItem.focus();
      await page.keyboard.press('Space');
      await page.waitForFunction(() => document.querySelector('[data-novie-thing-item="3"]')?.getAttribute('aria-checked') === 'true', null, { timeout: 5000 });
      await page.keyboard.press('Space');
      await page.waitForFunction(() => document.querySelector('[data-novie-thing-item="3"]')?.getAttribute('aria-checked') === 'false', null, { timeout: 5000 });
      await page.keyboard.press('Escape');
      await pane.waitFor({ state: 'detached', timeout: 5000 });
      check(true, `${name}: keyboard Space toggle and Escape close work`);
    } else {
      await pane.locator('[data-novie-thing-close]').click();
      await pane.waitFor({ state: 'detached', timeout: 5000 });
    }

    // 7. Open things in left rail (desktop) or phone menu (phone), including the thing under NO message.
    if (phone) {
      await page.locator('[data-menu-button]').click();
      await page.locator('[data-phone-menu="agents"]').waitFor({ timeout: 5000 });
    }
    const errandRow = page.locator('[data-novie-thing-row="h_errands001"]').first();
    await errandRow.waitFor({ timeout: 8000 });
    check(await errandRow.isVisible(), `${name}: thing under no message listed in ${phone ? 'phone menu' : 'left rail'}`);
    await shot('5-menu');
    await errandRow.click();
    await pane.waitFor({ timeout: 8000 });
    check((await pane.locator('[data-novie-thing-title]').innerText()).includes('Weekend errands'), `${name}: opens thing from menu`);
    await pane.locator('[data-novie-thing-close]').click();
    await pane.waitFor({ state: 'detached', timeout: 5000 });

    // 8. Planted faults: HTML/URL/script plain text (S1), unknown part refused (422), too big refused (422).
    await say('#list-hostile');
    const cards = page.locator('[data-novie-thing-card]');
    await page.waitForFunction(() => document.querySelectorAll('[data-novie-thing-card]').length >= 2, null, { timeout: 15000 });
    await cards.last().click();
    await pane.waitFor({ timeout: 8000 });
    const s1 = await page.evaluate(() => ({
      bad: window.__bad ?? null,
      links: document.querySelectorAll('[data-novie-thing-pane] a, [data-novie-things] a').length,
      imgs: document.querySelectorAll('[data-novie-thing-pane] img, [data-novie-things] img').length,
      scripts: document.querySelectorAll('[data-novie-thing-pane] script, [data-novie-things] script').length,
      text: document.querySelector('[data-novie-thing-pane]')?.textContent || '',
    }));
    check(s1.bad === null && s1.links === 0 && s1.imgs === 0 && s1.scripts === 0 && s1.text.includes('<script>window.__bad=1</script>'), `${name}: S1 hostile HTML/URL/script stays plain text`);
    await shot('6-hostile-plain');

    await doorApi(base, {
      rawThing: {
        thing: 'h_badkind99', rev: 1,
        look: { title: 'Bad', parts: [{ kind: 'slider', name: 'x' }] },
        values: { x: [] }, by: 'her', at: '2026-12-28T14:00:00Z', back: false,
        last: { added: [], removed: [], ticked: [], unticked: [] },
      },
    });
    const badKindRes = await ctx.request.get(`${base}/api/novie-tab/thing?thing=h_badkind99`);
    check(badKindRes.status() === 422 && (await badKindRes.json()).code === 'bad_thing', `${name}: unknown part refused with bad_thing`);

    await doorApi(base, {
      rawThing: {
        thing: 'h_toobig999', rev: 1,
        look: { title: 'Big', parts: [{ kind: 'list', name: 'a' }, { kind: 'list', name: 'b' }] },
        values: {
          a: Array.from({ length: 200 }, (_, i) => ({ text: `${String(i).padStart(3, '0')}${'x'.repeat(197)}`, done: false })),
          b: Array.from({ length: 200 }, (_, i) => ({ text: `${String(i).padStart(3, '0')}${'y'.repeat(197)}`, done: false })),
        },
        by: 'her', at: '2026-12-28T14:00:00Z', back: false,
        last: { added: [], removed: [], ticked: [], unticked: [] },
      },
    });
    const tooBigRes = await ctx.request.get(`${base}/api/novie-tab/thing?thing=h_toobig999`);
    check(tooBigRes.status() === 422 && (await tooBigRes.json()).code === 'bad_thing', `${name}: over-64KB thing refused with bad_thing`);

    check(elsewhere.length === 0, `${name}: no external requests`, elsewhere.join(' '));
    check(errors.length === 0, `${name}: no page errors`, errors.join(' | '));
    await ctx.close();
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); } finally { child.kill(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}`); process.exit(1); }
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(CASES.map((c) => one(browser, c))); } finally { await browser.close(); }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`); process.exit(failed ? 1 : 0);
})();
