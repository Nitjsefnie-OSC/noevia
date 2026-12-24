#!/usr/bin/env node
// Browser check: every server switch is on the page it belongs to (the page "Features" is gone), at 1440 and 390 wide, light and dark. Stub server, made-up content.
// QA_DIST=<built web>  QA_SHOTS=<folder for pictures>
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const net = require('node:net');
const { spawn } = require('node:child_process');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const SHOTS = process.env.QA_SHOTS || '';
if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });

let failed = 0;
const check = (ok, msg) => { if (!ok) failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'}: ${msg}`); };
const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.once('error', rej); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => res(port)); }); });
async function start(env) {
  const port = await freePort();
  const child = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, QA_AI_PANE: '1', QA_CLI_RUNNER: '1', QA_AGENT: '1', QA_CODE: '1', QA_MEMORY_SETTINGS: '1', ...env }, stdio: 'ignore' });
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i += 1) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return { child, base }; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 100)); }
  child.kill(); throw new Error('the stub server did not start');
}
const SIZES = { desktop: { viewport: { width: 1440, height: 900 } }, phone: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } };
const PLACES = { assistant: 'Assistant', layout: 'Layout', engine: 'Engine', privacy: 'Privacy', memory: 'Memory', providers: 'Providers', devices: 'Devices', agent: 'Agent', backups: 'Backups' };

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  // Each state has its own stub server, so the two walk side by side (one after the other ran past the runner's time limit).
  await Promise.all(['on', 'off'].map(async (state) => {
    const { child, base } = await start({ QA_ALL_FEATURES: state });
    try {
      for (const [size, opts] of Object.entries(SIZES)) for (const colorScheme of ['light', 'dark']) {
        const at = `${size} ${colorScheme}, all ${state}`;
        const ctx = await browser.newContext({ ...opts, colorScheme });
        if (state === 'on') await ctx.addInitScript(() => { try { if (!sessionStorage.getItem('qa')) { sessionStorage.setItem('qa', '1'); localStorage.setItem('noevia.v2.showUnfinished', 'true'); } } catch { /* ignore */ } });
        await ctx.addInitScript((t) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(t)); } catch { /* ignore */ } }, colorScheme);
        const login = await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
        if (login.status() !== 200) throw new Error(`login ${login.status()}`);
        const p = await ctx.newPage();
        const errors = []; const puts = [];
        p.on('pageerror', (e) => errors.push(e.message));
        p.on('request', (r) => { if (r.method() === 'PUT' && r.url().includes('/admin/features')) puts.push(r.url()); });
        const shot = async (name) => { if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `${name}-${state}-${size}-${colorScheme}.png`) }); };
        const go = async (hash) => { await p.goto('about:blank'); await p.goto(`${base}/${hash}`); await p.waitForTimeout(1800); };
        // The page holds the section an address names in place for a moment; a turn of the wheel ends that, as it does for a person.
        const reveal = async (loc) => { await p.evaluate(() => window.dispatchEvent(new Event('wheel'))); await p.waitForTimeout(150); await loc.evaluate((el) => el.scrollIntoView({ block: 'end' })); await p.waitForTimeout(300); };
        const seen = [];
        for (const [slug, place] of Object.entries(PLACES)) {
          await go(`#/settings/${slug}`);
          const rows = p.locator(`[data-feature-rows="${place}"]`);
          const n = await rows.locator('[data-feature-switch]').count();
          if (state === 'on') check(n > 0, `${at}: ${place} has its switches (${n})`);
          if (slug === 'memory') check(await p.locator('[data-brain-flag]').count() === 0, `${at}: Memory leaves out the switches nothing uses yet`);
          if (n === 0) continue;
          seen.push(...await rows.locator('[data-feature-switch]').evaluateAll((all) => all.map((b) => b.getAttribute('data-feature-switch'))));
          await reveal(rows);
          const m = await rows.evaluate((el) => ({ wide: el.scrollWidth - el.clientWidth, page: document.documentElement.scrollWidth - window.innerWidth, low: [...el.querySelectorAll('[data-setting-row]')].filter((r) => r.getBoundingClientRect().height < 44).length }));
          check(m.wide <= 0 && m.page <= 0 && m.low === 0, `${at}: ${place} fits, rows at least 44 high (${JSON.stringify(m)})`);
          await shot(slug);
        }
        await go('#/projects');
        const project = await p.evaluate(async () => { const w = await (await fetch('/api/workspace')).json(); return (w.projects.find((x) => x.name === 'QA HomeLab') || w.projects[0]).id; });
        await go(`#/projects/${project}/code`);
        await p.locator('.code-word').click(); await p.locator('#code-choices').waitFor(); await p.waitForTimeout(400);
        if (await p.locator('[data-choice="server"]').count()) { await p.locator('[data-choice="server"]').click(); await p.waitForTimeout(200); }
        const code = p.locator('[data-feature-rows="Code"]');
        const inCode = await code.locator('[data-feature-switch]').evaluateAll((all) => all.map((b) => b.getAttribute('data-feature-switch')));
        check((inCode.length > 0) === (state === 'on'), `${at}: a project's Code page shows its switches only while they are on (${inCode.length})`);
        if (inCode.length) { await reveal(code); await shot('code'); }
        seen.push(...inCode);
        check(new Set(seen).size === seen.length, `${at}: no switch is there twice`);
        if (state === 'on') check(seen.length === require('../../rs/contracts/features/catalog.json').features.length, `${at}: every switch of the server is somewhere (${seen.length})`);
        check(puts.length === 0, `${at}: looking around saves nothing`);

        await go('#/settings/advanced');
        const unfinished = p.locator('[data-unfinished-row]');
        check((await unfinished.count()) === (state === 'on' ? 1 : 0), `${at}: "Show unfinished features" is on Layout only while it is on`);
        if (await unfinished.count()) {
          await reveal(unfinished);
          await unfinished.getByRole('switch').click();
          await go('#/settings/advanced');
          check((await unfinished.count()) === 0, `${at}: switched off, it is gone the next time`);
        }
        await go('#/settings/features');
        check(await p.locator('[data-settings-section="assistant"]').count() === 1, `${at}: the old address of Features opens Response style (${await p.evaluate(() => location.hash)})`);
        const first = p.locator('[data-feature-rows="Assistant"] [data-feature-switch="steerQueue"]');
        await first.scrollIntoViewIfNeeded(); await first.focus(); await p.keyboard.press('Space'); await p.waitForTimeout(500);
        check(puts.length === 1 && (await first.getAttribute('aria-checked')) === String(state === 'off'), `${at}: a switch works with the keyboard and saves once`);
        await first.focus(); await p.keyboard.press('Space'); await p.waitForTimeout(400);
        await go('#/settings');
        await p.locator('[data-settings-search]:visible').first().fill('routing modes');
        await p.waitForTimeout(400);
        check(await p.locator('[data-settings-page-btn="engine"], [data-settings-group-btn="accounts-ai"]').count() === 1, `${at}: searching "routing modes" finds Models`);
        await shot('search');
        await p.locator('[data-settings-page-btn="engine"], [data-settings-group-btn="accounts-ai"]').first().click();
        await p.waitForTimeout(2500);
        check(await p.locator('[data-feature-switch="routingModes"]').evaluate((el) => { const r = el.getBoundingClientRect(); return r.top > 0 && r.bottom < window.innerHeight; }), `${at}: opening that hit shows the switch itself`);
        await shot('found');
        check(errors.length === 0, `${at}: no page errors (${errors.join(' | ').slice(0, 200)})`);
        await ctx.close();
      }
    } finally { child.kill(); }
  }));
  await browser.close();
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error(`Error: ${e.stack}`); process.exit(1); });
