#!/usr/bin/env node
// A font that comes late makes a talk shorter, and the browser moves the page back to the end by itself. If the last lines are drawn right then, before the page has heard of that,
// it must not take the move for the reader's own: a chat, Novie's page and a task in Code go on to their end. Seen in Code (#4851), where one round in three stood short of it.
// The font is held back until the talk stands at its end; the last lines come QA_AFTER ms after it takes effect (a list, one after the other). Phones, 320 and 393 px.
//   npm run build && node qa/v2-late-font.cjs        QA_ONLY=chat,novie,code  QA_ROUNDS=8  QA_AT_ONCE=5  QA_LOOK=1,0  QA_COUNT=1 only counts, for a build that is known to fail
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
const ONLY = (process.env.QA_ONLY || 'chat,novie,code').split(','); const ROUNDS = Number(process.env.QA_ROUNDS || 8); const AT_ONCE = Number(process.env.QA_AT_ONCE || 5);
const AFTER = (process.env.QA_AFTER || '0,1,2,3').split(',').map(Number); const COUNT = process.env.QA_COUNT === '1';
/** 1: something on the page asks for a size right when the font takes effect, 0: nothing does. */
const LOOKS = (process.env.QA_LOOK || '1,0').split(',').map(Number);
let failed = 0; const check = (ok, what) => { if (!ok) failed += 1; console.log(`${ok ? 'PASS' : 'FAIL'}: ${what}`); };
const now = Date.now(); const WORDS = 'the harbour was quiet when seven small lanterns were hung along the old pier and somebody had left a blue scarf on the bench by the water while the last boat came home slowly'.split(' ');
/** Made-up paragraphs of every length, so that with another font some of them get a line shorter. */
const text = (from, paragraphs) => Array.from({ length: paragraphs }, (_, p) => { const n = 9 + ((from + p) * 7) % 23; const s = Array.from({ length: n }, (_, i) => WORDS[(from * 5 + p * 11 + i) % WORDS.length]).join(' '); return `${s[0].toUpperCase()}${s.slice(1)}.`; }).join('\n\n');
const LAST = `The last lines are here.\n\n${text(3, 12)}`;

/** The files of the standard font set, as fonts.css names them. */
const FONTS = (() => {
  const dir = path.join(__dirname, '..', 'src', 'v2'); const css = fs.readFileSync(path.join(dir, 'fonts.css'), 'utf8');
  return [...css.matchAll(/@font-face \{([^}]*)\}/g)].map((m) => ({ family: /font-family: '([^']+)'/.exec(m[1])?.[1], weight: /font-weight: ([\d ]+);/.exec(m[1])?.[1] ?? '400', file: /url\('\.\/(fonts\/[^']+)'\)/.exec(m[1])?.[1] }))
    .filter((f) => f.file && /^(Onest|Kodchasan|SUSE)/.test(f.family)).map((f) => [f.family, f.weight, fs.readFileSync(path.join(dir, f.file)).toString('base64')]);
})();

const KINDS = {
  chat: { hash: '#/chat/qa-c1', box: '.run-talk [data-slot="scroll-area-viewport"], [data-slot="scroll-area-viewport"]:has(.thread)', held: '/api/chats/qa-c1/history', skip: 1,
    // The chat ends with his message; the server says that nothing runs, so the page reads once more, and the answer is there by then.
    async set(p, seed) {
      const history = [...Array.from({ length: 6 }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: text(seed + i, i % 2 ? 5 : 1) })), { role: 'user', content: text(9, 1) }]; let n = 0;
      await p.route(/\/api\/chats\/qa-c1\/history$/, (r) => { if (r.request().method() !== 'GET') return r.fallback(); n += 1; return r.fulfill({ json: { revision: `r${n}`, history: n === 1 ? history : [...history, { role: 'assistant', content: LAST }] } }); });
      await p.route(/\/api\/chat\/running$/, (r) => r.fulfill({ json: { running: false } }));
    } },
  novie: { hash: '#/agents', box: '.nt-scroll', held: '/api/novie-tab/history', skip: Infinity, env: { QA_NOVIE_TAB: '1' }, own: true,
    async open(p, base, ctx, seed) {
      const door = async (set) => (await fetch(`${base}/api/qa-novie-tab`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ set }) })).json();
      const { key } = await door({ history: Array.from({ length: 8 }, (_, i) => ({ message: `m_qa${i}`, at: new Date(now - (9 - i) * 60000).toISOString(), who: i % 2 ? 'novie' : 'him', text: text(seed + i, i % 2 ? 5 : 1), cut: false, pictures: 0 })) });
      const cdp = await ctx.newCDPSession(p); await cdp.send('WebAuthn.enable');
      const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
      await cdp.send('WebAuthn.addCredential', { authenticatorId, credential: { credentialId: Buffer.from(key.id, 'base64url').toString('base64'), isResidentCredential: false, rpId: 'localhost', privateKey: key.privateKey, signCount: 0 } });
      await p.locator('[data-novie-unlock], .nt-scroll .nt-her').first().waitFor({ timeout: 15000 }); if (await p.locator('[data-novie-unlock]').count()) await p.locator('[data-novie-unlock]').tap({ timeout: 3000 }).catch(() => undefined); // it opens by itself where it can
      await p.locator('.nt-scroll .nt-her').first().waitFor({ timeout: 15000 });
      return async () => { await door({ begins: [`The last lines are here.\n\n${text(3, 3)}`] }); /* one that fits: a longer one is met at its beginning */ await p.evaluate(() => { window.qaHold = true; document.dispatchEvent(new Event('visibilitychange')); }); };
    } },
  code: { hash: '#/code/garden/g2', box: '.code-scroll', held: '/api/projects/garden/code/g2/changes', skip: 0, env: { QA_CODE: '1' },
    async set(p, seed) {
      const base = { repository: 'garden-app', baseRef: 'main', createdAt: now - 9e6, updatedAt: now - 8e6, status: 'completed', capabilities: ['read_repository', 'edit_file'], steps: [], error: null, approval: null, result: { tools: 5 }, harness: { id: 'pi', label: 'pi' } };
      const j = (json) => (r) => r.fulfill({ json });
      await p.route(/\/api\/workspace$/, async (r) => { const res = await r.fetch(); const w = await res.json(); w.projects = [{ ...w.projects[0], id: 'garden', name: 'Garden', chats: [], files: [], memories: [], updatedAt: now }]; await r.fulfill({ response: res, json: w }); });
      await p.route(/\/api\/code\/(tasks|active)$/, j({ tasks: [], total: 0 }));
      await p.route(/\/api\/projects\/garden\/code$/, j({ repositories: [{ id: 'garden-app' }], capabilities: ['read_repository', 'edit_file'], defaultCapabilities: ['read_repository'], harnesses: [{ id: 'pi', label: 'pi', version: '1' }], promptPreparation: [], sandboxed: true, network: true, networkState: 'ready', tasks: [{ ...base, id: 'g2', task: text(2, 1), assistantOutput: { text: text(seed + 4, 6), truncated: false } }] }));
      await p.route(/\/code\/g2\/changes$/, j({ available: true, baseSha: 'a', headSha: 'b', truncated: false, files: [{ path: 'harbour.txt', patch: `diff --git a/harbour.txt b/harbour.txt\n@@ -0,0 +1,31 @@\n${Array.from({ length: 31 }, (_, i) => `+line ${i + 1}`).join('\n')}`, truncated: false }] }));
    } },
};
/** In the page: holds the answer that brings the last lines until the font is there, and \`after\` ms more. Nothing here measures the page. */
const HOLD = ({ held, skip, after, look }) => {
  let n = 0; let there; const font = new Promise((r) => { there = r; }); const real = window.fetch;
  window.qaFont = font; window.qaDone = false;
  // The font takes effect right after a frame was drawn, so what follows comes before the page is told of anything (it is told with the next frame). `look`: something on the page
  // asks for a size in between, as scripts do, and the browser moves the page there and then.
  window.qaGo = async (files) => {
    const faces = await Promise.all(files.map(([family, weight, data]) => new FontFace(family, Uint8Array.from(atob(data), (c) => c.charCodeAt(0)), { weight }).load()));
    requestAnimationFrame(() => { const c = new MessageChannel(); c.port1.onmessage = () => { faces.forEach((f) => document.fonts.add(f)); if (look) void document.body.offsetHeight; there(); }; c.port2.postMessage(0); });
  };
  window.fetch = async (...a) => { const res = await real(...a); const url = String(a[0]?.url ?? a[0]); if (url.includes(held) && (window.qaHold || n++ >= skip) && !(a[1]?.method && a[1].method !== 'GET')) { await Promise.race([font, new Promise((r) => setTimeout(r, 8000))]); if (after) await new Promise((r) => setTimeout(r, after)); window.qaDone = true; } return res; };
};
async function round(browser, base, kind, width, after, seed, look, probe = false) {
  const K = KINDS[kind]; const ctx = await browser.newContext({ viewport: { width, height: width === 320 ? 640 : 852 }, locale: 'en-GB', colorScheme: 'dark', deviceScaleFactor: 2, isMobile: true, hasTouch: true, reducedMotion: 'reduce' });
  try {
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
    await ctx.addInitScript(HOLD, { held: K.held, skip: K.skip === Infinity ? 1e9 : K.skip, after, look });
    const p = await ctx.newPage(); await p.route(/\.woff2/, () => undefined); // never comes by itself
    await K.set?.(p, seed); await p.goto(`${base}/ui-v2.html${K.hash}`, { waitUntil: 'commit' });
    const comes = await K.open?.(p, base, ctx, seed); await p.locator(K.box).first().waitFor({ timeout: 20000 }); await p.waitForTimeout(900);
    const stands = () => p.evaluate((q) => { const e = document.querySelector(q); return { top: Math.round(e.scrollTop), all: e.scrollHeight, view: e.clientHeight, short: Math.round(e.scrollHeight - e.scrollTop - e.clientHeight), last: /The last lines are here|line 31/.test(e.textContent) }; }, K.box);
    const first = await stands(); await comes?.(); await p.waitForTimeout(150); await p.evaluate((f) => window.qaGo(f), FONTS);
    if (probe) { await p.waitForTimeout(450); return { less: first.all - (await stands()).all }; }
    await p.waitForTimeout(1500); const end = await stands(); const done = await p.evaluate(() => window.qaDone);
    return { ok: done && end.last && !first.last, first, end };
  } catch (e) { return { ok: false, error: e.message.split('\n')[0] }; } finally { await ctx.close(); }
}
(async () => {
  const servers = [];
  const stub = async (env) => { const port = takePort(); servers.push(spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(port)], { env: { ...process.env, QA_DIST: DIST, AGENTS_BACKEND: '1', QA_AGENT_STATES: '1', ...env }, stdio: 'ignore' })); const base = `http://localhost:${port}`; for (let i = 0; i < 200; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) return base; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); } throw new Error('stub server did not start'); };
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (const kind of ONLY) {
      const shared = KINDS[kind].own ? null : await stub(KINDS[kind].env ?? {}); // Novie's door keeps one talk: each of them one of its own
      for (const width of (process.env.QA_WIDTHS || '320,393').split(',').map(Number)) {
        // Which made-up talk gets shorter with the font: only there can the browser move the page.
        let seed = 0; let less = 0;
        for (let from = 0; from < 24 && less < 20; from += AT_ONCE) { const got = await Promise.all(Array.from({ length: AT_ONCE }, async (_, k) => ({ seed: from + k, ...await round(browser, shared ?? await stub(KINDS[kind].env), kind, width, 6000, from + k, 0, true) }))); for (const g of got) if ((g.less ?? 0) > less) ({ seed, less } = g); }
        for (const look of LOOKS) {
        const all = []; let next = 0;
        await Promise.all(Array.from({ length: AT_ONCE }, async () => { const base = shared ?? await stub(KINDS[kind].env); while (next < ROUNDS) { const i = next++; all.push({ after: AFTER[i % AFTER.length], ...await round(browser, base, kind, width, AFTER[i % AFTER.length], seed, look) }); } }));
        const good = all.filter((r) => r.ok); const short = good.filter((r) => r.end.short > 8); const one = short[0] ?? good[0]; const bad = all.find((r) => !r.ok);
        const what = `${kind} at ${width} px, talk ${less} px shorter with the font${look ? ', looked at in between' : ''}: ${good.length - short.length} of ${all.length} rounds at the end, ${short.length} short of it${short.length ? ` (font + ${[...new Set(short.map((r) => r.after))].join(', ')} ms)` : ''}${good.length < all.length ? `, ${all.length - good.length} not played: ${JSON.stringify(bad).slice(0, 260)}` : ''}; one of them: ${JSON.stringify({ first: one?.first, end: one?.end })}`;
        if (COUNT) console.log(`COUNT ${what}`); else check(less > 0 && good.length === all.length && short.length === 0, what);
        }
      }
    }
  } catch (e) { check(false, `stopped: ${e.message}`); } finally { await browser.close(); for (const s of servers) s.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed'); process.exit(failed ? 1 : 0);
})();
