#!/usr/bin/env node
// noevia#4496: what a browser with an empty cache fetches before each screen is ready: the sign-in page and the signed-in chat page. Sizes are of
// the built files, raw and brotli (quality 11), so two builds compare whatever the server compresses. Also: with the shared text chunk of the
// person's language blocked, and with the network gone after the load, no screen shows a raw key (`chat.failure.x`).
//   npm run build && node qa/first-load-size.cjs            QA_DIST=<other dist> measures another build
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');

const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const PORT = takePort();
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
const LOCALES = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };
const RAW_KEY = /\b(?:chat|composer|projects|storage|tool|toolbox|account|upload|modelPopup)(?:\.[a-z][A-Za-z0-9]*){1,4}\b/;

function sizes(urls) {
  const out = { files: 0, raw: 0, br: 0, js: 0 };
  for (const u of new Set(urls)) {
    const f = path.join(DIST, decodeURIComponent(new URL(u).pathname));
    if (!f.startsWith(DIST) || !fs.existsSync(f) || !fs.statSync(f).isFile()) continue;
    const b = fs.readFileSync(f);
    // Fonts and pictures are compressed already.
    const br = /\.(js|css|html|svg|webmanifest|json)$/.test(f) ? zlib.brotliCompressSync(b).length : b.length;
    out.files++; out.raw += b.length; out.br += br; if (f.endsWith('.js')) out.js += br;
  }
  return out;
}
const kb = (n) => `${(n / 1024).toFixed(1)} KiB`;
const line = (name, s) => console.log(`SIZE ${name}: ${s.files} files, raw ${kb(s.raw)}, brotli ${kb(s.br)} (js ${kb(s.js)})`);

(async () => {
  const stub = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST }, stdio: 'ignore' });
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const out = () => fetch(`${BASE}/api/auth/logout`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' });
    const enter = async (p) => {
      const use = p.locator('form button[type=button], button').filter({ hasText: /password|Passwort|contraseña|mot de passe|passord|wachtwoord|senha|lösenord/i }).first();
      await p.locator('input[autocomplete^="username"], button').first().waitFor({ timeout: 10000 });
      if (!(await p.locator('input[autocomplete="current-password"]').count())) await use.click();
      await p.locator('input[autocomplete^="username"]').fill('qa-v2');
      await p.locator('input[autocomplete="current-password"]').fill('qa-v2-password');
      await p.locator('button[type=submit]').click();
    };
    const idle = (p) => p.waitForLoadState('networkidle');
    for (const locale of LOCALES) {
      await out();
      const ctx = await browser.newContext({ locale, viewport: { width: 1280, height: 800 }, serviceWorkers: 'block' });
      const p = await ctx.newPage();
      const asked = []; const errors = []; const seen = [];
      p.on('request', (r) => asked.push(r.url())); p.on('pageerror', (e) => errors.push(e.message));
      // Every text that is ever put on the page, not only the last one: a key that flashes counts.
      await p.addInitScript(() => { window.__seen = new Set(); new MutationObserver(() => { const t = document.body?.innerText; if (t) window.__seen.add(t); }).observe(document, { childList: true, subtree: true, characterData: true }); });
      await p.goto(`${BASE}/`); await idle(p);
      if (locale === 'en-GB' || locale === 'de-DE') line(`sign-in ${locale}`, sizes(asked));
      await enter(p);
      const later = p.getByRole('button', { name: /Set up later/ });
      await Promise.race([p.locator('textarea').first().waitFor({ timeout: 15000 }), later.waitFor({ timeout: 15000 }).catch(() => undefined)]).catch(() => undefined);
      if (await later.count()) await later.click();
      await idle(p);
      seen.push(...await p.evaluate(() => [...window.__seen]));
      // The cold signed-in load: the same account, a new empty cache.
      const cold = await browser.newContext({ locale, viewport: { width: 1280, height: 800 }, storageState: await ctx.storageState() });
      const q = await cold.newPage(); const coldAsked = [];
      q.on('request', (r) => coldAsked.push(r.url())); q.on('pageerror', (e) => errors.push(e.message));
      await q.goto(`${BASE}/#/chat/qa-c1`); await q.locator('textarea').first().waitFor({ timeout: 15000 }); await idle(q);
      if (locale === 'en-GB' || locale === 'de-DE') line(`signed in, a chat ${locale}`, sizes(coldAsked));
      // The network goes: a message fails with words, in the language on screen.
      await cold.setOffline(true);
      const box = q.locator('textarea').first();
      await box.fill('QA offline'); await box.press('Enter');
      const alert = q.locator('[role=alert]').filter({ hasText: /\S{3,}/ }).first();
      await alert.waitFor({ timeout: 15000 }).catch(() => undefined);
      const said = (await alert.count()) ? (await alert.innerText()).trim() : '';
      seen.push(await q.locator('body').innerText());
      const key = seen.map((t) => RAW_KEY.exec(t)?.[0]).find(Boolean);
      check(!key, `${locale}: no raw key is ever shown${key ? ` (${key})` : ''}`);
      check(said.length > 10, `${locale}: offline, the failed message says why: ${said.split('\n')[0].slice(0, 90)}`);
      check(errors.length === 0, `${locale}: no page error${errors.length ? ` (${errors[0].slice(0, 120)})` : ''}`);
      await cold.close(); await ctx.close();
    }
  } catch (e) { check(false, `Error ${e.message.slice(0, 300)}`); } finally { await browser.close(); stub.kill(); }
  process.exit(failed ? 1 : 0);
})();
