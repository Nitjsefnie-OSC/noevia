#!/usr/bin/env node
// How long until each start page can be used, and what a chat of 300 messages costs while it scrolls and while an answer comes in. Made-up data, no model.
//   node qa/first-load-time.cjs <web folder> <runs> <json out> name=dist [name=dist ...]      ONLY=novie,chat,code,long  SHOTS=<folder>  WATERFALL=1
// A phone (390x844) with a 4 times slower processor and Chrome's own "Slow 4G" (1.44 Mbit/s, 562 ms). Builds take turns, so load on the computer hits all of them alike.
'use strict';
const fs = require('fs'), path = require('path'), http = require('http'), http2 = require('http2'), os = require('os'), { execFileSync } = require('child_process'), zlib = require('zlib'), { spawn } = require('child_process');
const { takePort } = require('./ports.cjs');
const [web, runsArg, outFile, ...builds] = process.argv.slice(2);
const only = (process.env.ONLY || 'novie,chat,code,long').split(',');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const TYPE = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png', '.woff2': 'font/woff2', '.json': 'application/json', '.webmanifest': 'application/manifest+json' };
const PARA = 'The path follows the river for a while and then turns **uphill** past the old mill. Bring `water`, a map and something warm; the [timetable](https://example.com/times) lists a later bus.\n\n1. Start at the bridge\n2. Keep left at the fork\n3. Rest at the hut\n\n| Stop | Time | Note |\n|---|---|---|\n| Bridge | 9:30 | Coffee |\n| Hut | 11:10 | Soup |\n\n```js\nconst walk = stops.map((s) => s.name).join(" -> ");\n```\n';
const HISTORY = Array.from({ length: 300 }, (_, i) => (i % 2 ? { role: 'assistant', model: 'Synthetic-27B', content: `Answer ${i}.\n\n${PARA}` } : { role: 'user', content: `Question ${i}: how long is the walk?` }));
const WORDS = PARA.repeat(3).split(/(?<= )/);

// HEADERS says how files are kept: `live` (default) is what the public site sent on Dec 25, 2026: gzip; scripts, styles, fonts and pictures kept 4 hours, the manifest checked
// each time, the page and version.json never kept. `late` is the same after those 4 hours: each kept file is asked about again and answered 304. `kept` is what a year-long
// `immutable` on the hashed files under /v2-assets/ would give (not /v2-assets/logo/), everything else as `live`.
const HEADERS = process.env.HEADERS || 'live';
if (!['live', 'late', 'kept'].includes(HEADERS)) throw new Error(`HEADERS=${HEADERS}?`);
const keepFor = (p, ext) => {
  if (ext === '.html' || p === '/version.json') return 'no-store';
  if (ext === '.webmanifest' || ext === '.json') return 'no-cache';
  if (HEADERS === 'kept' && /^\/v2-assets\/[^/]+$/.test(p)) return 'public, max-age=31536000, immutable';
  return HEADERS === 'late' ? 'max-age=0' : 'max-age=14400';
};
// Chrome is told to trust this one key: behind a certificate it only puts up with, it keeps no file.
const trusted = () => require('crypto').createHash('sha256').update(new (require('crypto').X509Certificate)(CERT.cert).publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
/** The public site speaks HTTP/2: many requests side by side. HTTP/1.1 allows six at a time, and the seventh waits, which looks like a slow page. A made-up certificate for this run only. */
const CERT = (() => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'first-load-'));
  try {
    execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-subj', '/CN=localhost', '-keyout', path.join(dir, 'k'), '-out', path.join(dir, 'c')], { stdio: 'ignore' });
    return { key: fs.readFileSync(path.join(dir, 'k')), cert: fs.readFileSync(path.join(dir, 'c')) };
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
})();
const ONE = new Set(['connection', 'keep-alive', 'transfer-encoding', 'upgrade', 'proxy-connection']);
const plain = (headers) => Object.fromEntries(Object.entries(headers).filter(([k]) => !k.startsWith(':') && !ONE.has(k)));
/** The files as the public site sends them; the rest goes to the stub. */
function front(dist, port, stubPort) {
  const kept = new Map();
  const srv = http2.createSecureServer({ ...CERT, allowHTTP1: true }, (req, res) => {
    const p = decodeURIComponent(req.url.split('?')[0]);
    if (p === '/api/chats/big/history' && req.method === 'GET') { res.writeHead(200, { 'content-type': 'application/json' }); res.end(JSON.stringify({ history: HISTORY, revision: 'r1', archived: 0 })); return; }
    if (p === '/api/chat' && req.method === 'POST') {
      req.resume(); res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
      let i = 0; const send = (d) => res.write(`data: ${JSON.stringify(d)}\n\n`); send({ type: 'meta', model: 'Synthetic-27B' });
      const t = setInterval(() => { if (res.destroyed) { clearInterval(t); return; } if (i >= 200) { clearInterval(t); send({ type: 'done' }); res.end(); return; } send({ type: 'delta', text: WORDS[i++ % WORDS.length] }); }, 33);
      return;
    }
    const f = path.join(dist, p === '/' ? 'index.html' : p);
    if (!p.startsWith('/api') && f.startsWith(dist) && fs.existsSync(f) && fs.statSync(f).isFile()) {
      const ext = path.extname(f);
      if (!kept.has(f)) { const b = fs.readFileSync(f); kept.set(f, /\.(js|css|html|svg|json|webmanifest)$/.test(f) && b.length > 1024 ? { gz: true, b: zlib.gzipSync(b) } : { b }); }
      const k = kept.get(f), etag = '"' + k.b.length + '"';
      const h = { 'content-type': TYPE[ext] || 'application/octet-stream', etag, 'cache-control': keepFor(p, ext), ...(k.gz ? { 'content-encoding': 'gzip' } : {}) };
      if (req.headers['if-none-match'] === etag) { res.writeHead(304, h); res.end(); return; }
      res.writeHead(200, { ...h, 'content-length': k.b.length }); res.end(k.b); return;
    }
    const up = http.request({ port: stubPort, host: '127.0.0.1', path: req.url, method: req.method, headers: { host: `localhost:${stubPort}`, ...plain(req.headers) } }, (r) => { res.writeHead(r.statusCode, plain(r.headers)); r.pipe(res); });
    up.on('error', () => { res.destroy(); }); req.pipe(up);
  });
  return new Promise((r) => srv.listen(port, '127.0.0.1', () => r(srv)));
}

const READY = {
  novie: () => [...document.querySelectorAll('button, textarea')].some((e) => e.getClientRects().length && (e.tagName === 'TEXTAREA' ? !e.disabled : /passkey|unlock/i.test(e.textContent + (e.getAttribute('aria-label') || '')))),
  chat: () => { const t = document.querySelector('textarea'); return !!t && t.getClientRects().length > 0 && !t.disabled && !t.closest('[inert]'); },
  code: () => [...document.querySelectorAll('main [data-code-new], main [data-code-page] textarea')].some((e) => e.getClientRects().length && !e.disabled && !e.closest('[inert]')),
};
const HASH = { novie: '#/agents', chat: '#/chat', code: '#/code' };
const metrics = async (cdp) => Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((m) => [m.name, m.value]));

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined, args: [`--ignore-certificate-errors-spki-list=${trusted()}`] });
  const results = []; const sites = [];
  for (const b of builds) {
    const i = b.indexOf('='), name = b.slice(0, i), dist = path.resolve(b.slice(i + 1)), port = takePort(), stubPort = takePort();
    const srv = await front(dist, port, stubPort);
    const stub = spawn(process.execPath, [path.join(web, 'qa/v2-stub-server.cjs'), String(stubPort)], { env: { ...process.env, QA_DIST: dist, QA_NOVIE_TAB: '1', QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: 'ignore' });
    for (let n = 0; n < 100; n++) { try { await fetch(`http://127.0.0.1:${stubPort}/api/ready`); break; } catch { await sleep(100); } }
    const base = `https://localhost:${port}`, ctx = await browser.newContext({ locale: 'en-GB', serviceWorkers: 'block' });
    const p = await ctx.newPage(); await p.goto(base + '/');
    await p.evaluate(() => fetch('/api/auth/login/password', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'qa-v2', password: 'qa-v2-password' }) }).then((r) => r.json()));
    await p.goto(base + '/#/agents'); await p.reload(); await sleep(2500);
    if (process.env.SHOTS) await p.screenshot({ path: path.join(process.env.SHOTS, `${name}-signedin.png`) });
    sites.push({ name, base, srv, stub, state: await ctx.storageState() }); await ctx.close();
  }
  const phone = (s) => browser.newContext({ locale: process.env.LOCALE || 'en-GB', viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, serviceWorkers: 'block', storageState: s.state });
  const slow = async (cdp, net) => { await cdp.send('Network.enable'); await cdp.send('Performance.enable'); await cdp.send('Emulation.setCPUThrottlingRate', { rate: 4 }); if (net) await cdp.send('Network.emulateNetworkConditions', { offline: false, latency: 562.5, downloadThroughput: 1.44e6 / 8, uploadThroughput: 675e3 / 8 }); };
  const load = async (s, page, kind, ctx) => {
    const p = await ctx.newPage(), cdp = await ctx.newCDPSession(p); await slow(cdp, true);
    let bytes = 0, files = 0, js = 0; const types = new Map();
    cdp.on('Network.responseReceived', (e) => { types.set(e.requestId, e.response.url); });
    cdp.on('Network.loadingFinished', (e) => { bytes += e.encodedDataLength; files++; if (/\.js(\?|$)/.test(types.get(e.requestId) || '')) js += e.encodedDataLength; });
    await p.addInitScript(() => { window.__long = 0; try { new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__long += Math.max(0, e.duration - 50); }).observe({ type: 'longtask', buffered: true }); } catch {} });
    await p.addInitScript(`window.__ready=0;(()=>{const f=${READY[page]};const tick=()=>{try{if(document.body&&f()){window.__ready=performance.now();return}}catch{}requestAnimationFrame(tick)};requestAnimationFrame(tick)})()`);
    await p.goto(`${s.base}/${HASH[page]}`, { waitUntil: 'commit' });
    await p.waitForFunction(() => window.__ready > 0, null, { timeout: 20000, polling: 50 });
    const at = await p.evaluate(() => ({ ready: Math.round(window.__ready), fcp: Math.round(performance.getEntriesByName('first-contentful-paint')[0]?.startTime ?? 0), blocked: Math.round(window.__long) }));
    const m = await metrics(cdp); const r = { build: s.name, page, kind, ...at, kB: Math.round(bytes / 1000), jsKB: Math.round(js / 1000), files, scriptMs: Math.round(m.ScriptDuration * 1000) };
    if (process.env.SHOTS) await p.screenshot({ path: path.join(process.env.SHOTS, `${s.name}-${page}-${kind}.png`) });
    if (process.env.WATERFALL) r.waterfall = await p.evaluate(() => performance.getEntriesByType('resource').map((e) => `${Math.round(e.startTime)}-${Math.round(e.responseEnd)} ${e.name.replace(location.origin, '')}`));
    results.push(r); console.log(JSON.stringify(r)); await p.close(); return r;
  };
  for (let run = 0; run < +runsArg; run++) for (const s of run % 2 ? [...sites].reverse() : sites) {
    for (const page of ['novie', 'chat', 'code']) if (only.includes(page)) {
      const ctx = await phone(s); await load(s, page, 'cold', ctx); await sleep(1500); await load(s, page, 'again', ctx); await ctx.close();
    }
    if (only.includes('long')) {
      const ctx = await phone(s), p = await ctx.newPage(), cdp = await ctx.newCDPSession(p); await slow(cdp, false);
      await p.goto(`${s.base}/#/chat/big`); await p.locator('.msg-a').nth(149).waitFor({ timeout: 60000 }); await sleep(2500);
      const v = p.locator('[data-radix-scroll-area-viewport], .thread').first();
      const frames = () => p.evaluate(() => { window.__f = []; let last = performance.now(); window.__on = true; const t = (n) => { window.__f.push(n - last); last = n; if (window.__on) requestAnimationFrame(t); }; requestAnimationFrame(t); });
      const done = () => p.evaluate(() => { window.__on = false; const f = window.__f.slice(1).sort((a, b) => a - b); return { p95: Math.round(f[Math.floor(f.length * 0.95)]), worst: Math.round(f[f.length - 1]), over50: f.filter((x) => x > 50).length }; });
      let a = await metrics(cdp); await frames();
      await p.evaluate(async () => { let el = document.querySelector('.thread'); while (el && el.scrollHeight <= el.clientHeight + 5) el = el.parentElement; for (let i = 0; i < 90; i++) { el.scrollTop -= 600; await new Promise((r) => requestAnimationFrame(r)); } window.__el = el; });
      let f = await done(), b = await metrics(cdp); const d = (k) => Math.round((b[k] - a[k]) * 1000);
      let r = { build: s.name, page: 'long chat', kind: 'scroll', script: d('ScriptDuration'), layout: d('LayoutDuration'), style: d('RecalcStyleDuration'), task: d('TaskDuration'), ...f }; results.push(r); console.log(JSON.stringify(r));
      await p.evaluate(() => { window.__el.scrollTop = window.__el.scrollHeight; }); await sleep(800);
      const box = p.locator('textarea').first(); await box.fill('Tell me more'); a = await metrics(cdp); await frames(); const t0 = Date.now();
      await box.press('Enter'); await p.locator('[data-streaming=true]').waitFor({ timeout: 20000 }).catch(() => undefined); await p.waitForFunction(() => !document.querySelector('[data-streaming=true]'), null, { timeout: 120000, polling: 100 }).catch(() => undefined);
      const wall = Date.now() - t0; f = await done(); b = await metrics(cdp);
      r = { build: s.name, page: 'long chat', kind: 'answer', wall, script: d('ScriptDuration'), layout: d('LayoutDuration'), style: d('RecalcStyleDuration'), task: d('TaskDuration'), ...f }; results.push(r); console.log(JSON.stringify(r));
      if (process.env.SHOTS) await p.screenshot({ path: path.join(process.env.SHOTS, `${s.name}-long.png`) });
      await ctx.close();
    }
  }
  await browser.close(); for (const s of sites) { s.srv.close(); s.stub.kill(); }
  const med = (a) => a.sort((x, y) => x - y)[Math.floor(a.length / 2)], groups = new Map();
  for (const r of results) { const k = `${r.page} ${r.kind}|${r.build}`; if (!groups.has(k)) groups.set(k, []); groups.get(k).push(r); }
  console.log('MEDIANS'); for (const k of [...groups.keys()].sort()) { const g = groups.get(k), o = {}; for (const n of Object.keys(g[0])) if (typeof g[0][n] === 'number') o[n] = med(g.map((x) => x[n])); console.log(k, JSON.stringify(o)); }
  fs.writeFileSync(outFile, JSON.stringify(results, null, 1)); process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
