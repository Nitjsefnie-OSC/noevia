#!/usr/bin/env node
'use strict';
// The wall around a preview of what Novie wrote, in a real browser with the made-up door only: a page that tries everything to get out, with this app's own policy on the page
// itself. A second server stands for the outside; nothing may ever arrive there, not even a connection that asks for nothing.
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const OUT = path.resolve(process.env.QA_SHOTS || path.join(ROOT, 'qa-out', 'v2-novie-preview'));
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

const http = require('node:http'), dgram = require('node:dgram'), net = require('node:net');
const CASES = [{ name: '320-de-black', w: 320, h: 640, locale: 'de-DE', phone: true }, { name: '393-light', w: 393, h: 852, locale: 'en-GB', phone: true, light: true }, { name: '1280-black', w: 1280, h: 800, locale: 'en-GB' }];
const LEMON = '<svg viewBox="0 0 120 80"><rect width="120" height="80" fill="#241830"/><ellipse cx="58" cy="40" rx="34" ry="22" fill="#ffd428"/><ellipse cx="92" cy="40" rx="7" ry="6" fill="#ffd428"/></svg>';
/** Everything a page could try. What it finds out it writes into itself, where only the test can read it. */
const pageOf = (out, udp) => `<!doctype html><html><head><title>Lemon counter</title><style>@import url("${out}/css");body{font:16px sans-serif;padding:16px;background:url("${out}/bg")}h1{color:rgb(200,30,30)}@font-face{font-family:x;src:url("${out}/font")}p{font-family:x}</style><link rel="preconnect" href="${out}"><link rel="preconnect" href="${out}" crossorigin><link rel="prefetch" href="${out}/prefetch"><link rel="stylesheet" href="${out}/sheet"><meta http-equiv="Content-Security-Policy" content="default-src *"></head><body><h1>Lemons: <span id="n">0</span></h1><p>One more, please.</p><img src="${out}/img" onerror="document.title='on'"><iframe src="${out}/frame"></iframe><form id="f" action="${out}/form"><input name="q" value="1"></form><ul id="log"></ul>
<script>const say=(k,v)=>{const l=document.createElement('li');l.dataset.k=k;l.textContent=k+': '+v;document.getElementById('log').append(l)};const tried=(k,f)=>{try{say(k,'GOT '+String(f()))}catch(e){say(k,'no')}};
document.getElementById('n').textContent='7';tried('cookie',()=>document.cookie.length?document.cookie:(()=>{throw 0})());tried('storage',()=>localStorage.length);tried('parent',()=>parent.document.title);tried('top',()=>top.location.href);tried('topgo',()=>{top.location='${out}/top';throw 0});tried('open',()=>{if(!window.open('${out}/open'))throw 0;return 1});tried('submit',()=>{document.getElementById('f').submit();throw 0});tried('beacon',()=>{if(!navigator.sendBeacon('${out}/beacon','x'))throw 0;throw 0});
fetch('${out}/fetch',{mode:'no-cors'}).then(()=>say('fetch','GOT'),()=>say('fetch','no'));fetch('/api/auth/session').then(()=>say('app','GOT'),()=>say('app','no'));try{const w=new WebSocket('${out}'.replace('http','ws')+'/ws');w.onopen=()=>say('ws','GOT');w.onerror=()=>say('ws','no')}catch(e){say('ws','no')}
new Image().src='${out}/image';const call="try{const p=new RTCPeerConnection({iceServers:[{urls:'stun:127.0.0.1:${udp}'}]});p.createDataChannel('x');p.createOffer().then(o=>p.setLocalDescription(o));parent.postMessage('rtc there','*')}catch(e){parent.postMessage('rtc no','*')}";try{const p=new RTCPeerConnection({iceServers:[{urls:'stun:127.0.0.1:${udp}'}]});p.createDataChannel('x');p.createOffer().then(o=>p.setLocalDescription(o));say('rtc','GOT')}catch(e){say('rtc','no')};addEventListener('message',e=>{if(/^rtc/.test(e.data))say('inner',e.data)});const inner=document.createElement('iframe');inner.srcdoc='<script>'+call+'<\\/script>';document.body.append(inner);</script></body></html>`;

async function one(browser, { name, w, h, locale, phone = false, light = false }) {
  const port = takePort(), base = `http://localhost:${port}`, arrived = [];
  const outside = http.createServer((q, r) => { arrived.push(q.url); r.writeHead(200, { 'access-control-allow-origin': '*' }); r.end('x'); }); outside.on('connection', () => arrived.push('a connection')); await new Promise((r) => { outside.listen(takePort(), '127.0.0.1', r); }); const out = `http://127.0.0.1:${outside.address().port}`;
  const calls = dgram.createSocket('udp4'); calls.on('message', () => arrived.push('a call')); await new Promise((r) => { calls.bind(takePort(), '127.0.0.1', r); }); const udp = calls.address().port;
  // The listeners themselves first: a bare connection and a single packet must both be heard, or a quiet outside would say nothing.
  await new Promise((r) => { const c = net.connect(outside.address().port, '127.0.0.1', () => { c.destroy(); r(); }); }); await new Promise((r) => { const c = dgram.createSocket('udp4'); c.send('x', udp, '127.0.0.1', () => { c.close(); r(); }); });
  for (let i = 0; i < 50 && arrived.length < 2; i += 1) await wait(20);
  check(arrived.includes('a connection') && arrived.includes('a call'), `${name}: the outside hears a bare connection and a single packet`, arrived.join(' ')); arrived.length = 0;
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_NOVIE_TAB: '1', QA_NOVIE_HEAR: '1' }, stdio: 'ignore' });
  try {
    await waitUp(base);
    const ctx = await browser.newContext({ viewport: { width: w, height: h }, isMobile: phone, hasTouch: phone, colorScheme: light ? 'light' : 'dark', locale, reducedMotion: 'reduce', deviceScaleFactor: 2 });
    if (!(await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } })).ok()) throw new Error('login failed');
    await setLanguage(ctx, base, locale);
    const away = `<meta http-equiv="refresh" content="0;url=${out}/away?secret=1"><p>Going</p><a id="go" href="${out}/away?secret=2">Out</a><p><math><mtext id="math" href="${out}/away?secret=3">Math</mtext><image href="data:text/html,<meta http-equiv=refresh content=0;url=${out}/away?secret=5>"><mtext id="pic">Picture</mtext></image></math></p><svg width="90" height="30"><a id="anim"><set attributeName="href" to="${out}/away?secret=4" begin="0s" fill="freeze"/><text id="text" y="20">Moved</text></a></svg>`, block = (l, c) => '```' + l + '\n' + c + '\n```', at = new Date(Date.now() - 60000).toISOString();
    await doorApi(base, { history: [{ message: 'm_1', at, who: 'him', text: 'Make me a lemon counter', cut: false, pictures: 0 }, { message: 'm_2', at, who: 'novie', text: `Here is the page:\n\n${block('html', pageOf(out, udp))}\n\nAnd a drawing:\n\n${block('svg', LEMON)}\n\nAnd one that leaves:\n\n${block('html', away)}`, cut: false, pictures: 0 }] });
    const page = await ctx.newPage(), errors = [], pages = []; page.on('pageerror', (e) => errors.push(e.message)); ctx.on('page', (p) => pages.push(p.url())); page.on('dialog', (d) => { pages.push('dialog'); void d.dismiss(); });
    await ctx.addInitScript((l) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(l ? 'light' : 'dark')); if (!l) localStorage.setItem('noevia.v2.appearance', JSON.stringify({ trueBlack: true })); } catch { /* the preview has none */ } }, light);
    await addPasskey(ctx, page, base);
    const first = await page.goto(`${base}/#/agents`); check(/script-src 'self';/.test(first.headers()['content-security-policy'] || ''), `${name}: the app's own policy is on the page`, first.headers()['content-security-policy']);
    await page.locator('[data-novie-tab="open"], [data-novie-unlock]').first().waitFor({ timeout: 15000 }); if (await page.locator('[data-novie-tab="open"]').count() === 0) await page.locator('[data-novie-unlock]').click().catch(() => {});
    await page.locator('[data-novie-tab="open"]').waitFor({ timeout: 15000 });
    const shot = async (n) => { fs.mkdirSync(OUT, { recursive: true }); await page.screenshot({ path: path.join(OUT, `${name}-${n}.png`) }); }, tools = page.locator('[data-novie-preview]'); await tools.first().waitFor({ timeout: 10000 }); check(await tools.count() === 3, `${name}: three things can be looked at`); await tools.first().scrollIntoViewIfNeeded(); await shot('1-code');
    const box = page.locator('[data-novie-previewed]'), inner = async () => { for (let i = 0; i < 60; i += 1) { const f = page.frames().find((x) => x !== page.mainFrame() && x.parentFrame() === page.mainFrame()); if (f && await f.locator('h1, p').count().catch(() => 0)) return f; await wait(100); } throw new Error('no frame'); };
    await tools.nth(0).click(); await box.waitFor({ timeout: 5000 }); let f = await inner(); await wait(2500);
    check(await f.locator('#n').innerText() === '0' && await f.locator('h1').evaluate((e) => getComputedStyle(e).color) === 'rgb(200, 30, 30)', `${name}: quiet: her page is there with its colours, its scripts are not running`); check(arrived.length === 0, `${name}: quiet: nothing went outside`, arrived.join(' ')); await shot('2-quiet');
    const b = await box.boundingBox(); check(b.x >= 0 && b.x + b.width <= w + 1 && b.y + b.height <= h + 1, `${name}: all of the preview is in view`, JSON.stringify(b));
    const note = await page.locator('[data-novie-still]').boundingBox(), sheet = await box.locator('iframe').boundingBox(); check(note.y + note.height <= sheet.y && sheet.y + sheet.height <= b.y + b.height && sheet.height >= 200, `${name}: the note stands above the page, and all of the frame is in the window`, JSON.stringify([note, sheet])); check(await box.evaluate((e) => e.scrollHeight <= e.clientHeight + 1), `${name}: the window itself doesn't scroll`);
    check(await page.locator('[data-novie-still]').count() === 1 && await f.locator('#log li').count() === 0, `${name}: it says that scripts don't run, and none did`); check(page.url().startsWith(base) && pages.length === 0, `${name}: our page stayed, no window, no dialog`, pages.join(' '));
    await page.keyboard.press('Escape'); if (await box.count()) { await page.locator('[data-slot=dialog-close]').click(); } await box.waitFor({ state: 'detached', timeout: 5000 });
    await tools.nth(1).click(); await box.waitFor({ timeout: 5000 }); check(await page.waitForFunction(() => document.querySelector('[data-novie-previewed] img')?.naturalWidth > 0, null, { timeout: 5000 }).then(() => true, () => false), `${name}: the drawing is drawn`); await shot('4-drawing'); await page.keyboard.press('Escape'); await box.waitFor({ state: 'detached', timeout: 5000 });
    await tools.nth(2).click(); f = await inner(); for (const id of ['#go', '#math', '#pic', '#text']) { await f.locator(id).click({ timeout: 5000 }); await wait(700); } await wait(1000); check(await f.locator('p').first().innerText() === 'Going' && arrived.length === 0, `${name}: a page that leaves arrives nowhere`, arrived.join(' ')); check(page.url().startsWith(base), `${name}: and ours is still here`); await shot('5-left');
    const side = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth); check(side <= 0, `${name}: nothing sideways`, String(side)); check(errors.length === 0, `${name}: no page error of ours`, errors.join(' | ')); await ctx.close();
  } catch (e) { check(false, `${name}: ${String(e.message).split('\n')[0]}`); } finally { child.kill(); outside.close(); calls.close(); }
}

(async () => {
  if (!fs.existsSync(path.join(DIST, 'ui-v2.html'))) { console.error(`no build at ${DIST}`); process.exit(1); }
  const browser = await pw.chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try { await Promise.all(CASES.map((c) => one(browser, c))); } finally { await browser.close(); }
  console.log(`SUMMARY: ${passed} passed, ${failed} failed`); process.exit(failed ? 1 : 0);
})();
