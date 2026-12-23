// Synthetic Playwright verification & frame-strip screenshot harness for web v2 motion overhaul.
// Serves a pre-built dist directory (QA_DIST_DIR) or Vite dev server with synthetic API responses only.
// Usage: node tests/workflow/animation-playwright.mjs <round-label> [out-dir]
import { createRequire } from 'node:module';
import { createServer } from 'node:http';
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { extname, join, resolve } from 'node:path';
import { spawn } from 'node:child_process';

const require = createRequire(import.meta.url);
const pwPath = process.env.PLAYWRIGHT_CORE_PATH || 'playwright-core';
const { chromium } = require(pwPath);

const round = process.argv[2] || 'r1';
const outDir = resolve(process.argv[3] || `../reports/animation/${round}`);
mkdirSync(outDir, { recursive: true });

const PORT = Number(process.env.QA_PORT || 5191);
const BASE_URL = `http://127.0.0.1:${PORT}`;
const NOW = Date.UTC(2026, 11, 19, 18, 0, 0);

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.mjs': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
  '.woff': 'font/woff',
  '.ttf': 'font/ttf',
  '.json': 'application/json; charset=utf-8',
};

const CHATS = [
  {
    id: 'chat-synth-1',
    title: 'Design system notes',
    updatedAt: NOW - 600_000,
    createdAt: NOW - 3_600_000,
    projectId: null,
    routing: 'local',
    model: 'local-synth-7b',
    messages: [
      { id: 'm-1', role: 'user', content: 'Summarize our spacing and elevation rules in two bullets.', createdAt: NOW - 3_500_000 },
      { id: 'm-2', role: 'assistant', content: '- Use the 4px spacing grid tokens for padding and gaps.\n- Express elevation with subtle tonal steps instead of heavy borders.', createdAt: NOW - 3_490_000 },
    ],
  },
];

async function startStatic(distDir) {
  const root = resolve(distDir);
  const srv = createServer((req, res) => {
    const rawPath = (req.url || '/').split('?')[0];
    let filePath = join(root, rawPath === '/' ? 'ui-v2.html' : rawPath);
    if (!filePath.startsWith(root) || !existsSync(filePath) || statSync(filePath).isDirectory()) {
      filePath = join(root, 'ui-v2.html');
    }
    const ext = extname(filePath);
    res.writeHead(200, { 'content-type': MIME[ext] || 'application/octet-stream' });
    res.end(readFileSync(filePath));
  });
  await new Promise((res) => srv.listen(PORT, '127.0.0.1', res));
  return { close: () => new Promise((res) => srv.close(res)) };
}

async function startVite() {
  const proc = spawn(
    process.execPath,
    ['node_modules/vite/bin/vite.js', '--configLoader', 'runner', '--config', 'vite.v2.config.ts', '--host', '127.0.0.1', '--port', String(PORT), '--strictPort'],
    { cwd: resolve('.'), stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let ready = false;
  await new Promise((res, rej) => {
    const timer = setTimeout(() => rej(new Error('Vite dev server timed out')), 30_000);
    const onData = (buf) => {
      if (String(buf).includes(`:${PORT}`)) {
        ready = true;
        clearTimeout(timer);
        res();
      }
    };
    proc.stdout.on('data', onData);
    proc.stderr.on('data', onData);
    proc.on('exit', (code) => {
      if (!ready) {
        clearTimeout(timer);
        rej(new Error(`Vite exited early with code ${code}`));
      }
    });
  });
  return { close: async () => { proc.kill('SIGTERM'); } };
}

async function stubRoutes(page) {
  await page.route('**/version.json*', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ version: 'dev' }) }));
  await page.route('**/favicon.ico', (r) => r.fulfill({ status: 204 }));
  await page.route('**/api/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname;
    const method = req.method().toUpperCase();
    const sendJson = (body, status = 200) =>
      route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });

    if (p === '/api/auth/session') {
      return sendJson({
        authenticated: true,
        setupRequired: false,
        user: {
          id: 'u_synth',
          username: 'reviewer',
          displayName: 'Alex Reviewer',
          role: 'admin',
          diaryEnabled: false,
        },
      });
    }
    if (p === '/api/features') return sendJson({ flags: {} });
    if (p === '/api/health') return sendJson({ ok: true, inferenceUp: true });
    if (p === '/api/account/preferences') {
      return sendJson({
        notifications: { replyFinished: true, approvalNeeded: true },
        sendKey: 'enter',
        locale: 'en-US',
        tools: { personal: [], off: [] },
      });
    }
    if (p === '/api/profile') {
      return sendJson({ id: 'u_synth', username: 'reviewer', displayName: 'Alex Reviewer', role: 'admin' });
    }
    if (p === '/api/chats' && method === 'GET') {
      return sendJson({
        chats: CHATS.map((c) => ({
          id: c.id, title: c.title, updatedAt: c.updatedAt, createdAt: c.createdAt,
          projectId: c.projectId, routing: c.routing, model: c.model,
        })),
      });
    }
    if (p === '/api/workspace') {
      return sendJson({
        freeChats: CHATS.map((c) => ({
          id: c.id, title: c.title, updatedAt: c.updatedAt, createdAt: c.createdAt,
          projectId: null, routing: c.routing, model: c.model,
        })),
        projects: [{ id: 'proj-synth-1', name: 'Frontend Motion', updatedAt: NOW - 1000, chats: [] }],
        archivedChats: [],
      });
    }
    const chatMatch = p.match(/^\/api\/chats\/([^/]+)(?:\/(?:messages|history))?$/);
    if (chatMatch && method === 'GET') {
      const found = CHATS.find((c) => c.id === chatMatch[1]);
      if (found) return sendJson({ id: found.id, title: found.title, messages: found.messages });
      return sendJson({ id: chatMatch[1], title: 'New chat', messages: [] });
    }
    if (p === '/api/models' || p === '/api/models/installed') {
      return sendJson({
        models: [
          { id: 'local-synth-7b', name: 'Synth Local 7B', source: 'local', provider: 'local', available: true, loaded: true, contextLength: 32768 },
          { id: 'local-synth-14b', name: 'Synth Local 14B', source: 'local', provider: 'local', available: true, loaded: false, contextLength: 65536 },
        ],
      });
    }
    if (p === '/api/projects') return sendJson({ projects: [{ id: 'proj-synth-1', name: 'Frontend Motion', updatedAt: NOW - 1000 }] });
    if (p === '/api/tasks' || p === '/api/agents' || p === '/api/missions' || p === '/api/downloads' || p === '/api/tunes') return sendJson({ items: [], tasks: [], agents: [], downloads: [], jobs: [], tunes: [] });
    if (p === '/api/providers') return sendJson({ providers: [] });
    if (p === '/api/workspaces') return sendJson({ workspaces: [] });
    return sendJson({});
  });
}

async function captureStrip(page, prefix, steps) {
  const frames = [];
  for (let i = 0; i < steps.length; i++) {
    const ms = steps[i];
    if (ms > 0) await page.waitForTimeout(ms);
    const fname = `${prefix}-f${i}.png`;
    await page.screenshot({ path: resolve(outDir, fname), animations: 'allow' });
    frames.push(fname);
  }
  return frames;
}

async function run() {
  const distDir = process.env.QA_DIST_DIR || '';
  const server = distDir ? await startStatic(distDir) : await startVite();
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.CHROMIUM_PATH || undefined,
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  const metrics = { round, source: distDir || 'vite', checks: {}, errors: [] };

  try {
    // --- DESKTOP 1440x900 ---
    const dCtx = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'no-preference' });
    const dPage = await dCtx.newPage();
    dPage.on('pageerror', (e) => metrics.errors.push(`pageerror: ${e.message}`));
    await dPage.addInitScript(() => {
      window.__longTasks = [];
      try {
        const obs = new PerformanceObserver((list) => {
          for (const e of list.getEntries()) window.__longTasks.push({ name: e.name, duration: Math.round(e.duration) });
        });
        obs.observe({ type: 'longtask', buffered: true });
      } catch {}
    });
    await stubRoutes(dPage);
    await dPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-1`, { waitUntil: 'networkidle' });
    await dPage.waitForTimeout(400);
    await dPage.screenshot({ path: resolve(outDir, '1440-chat-idle.png') });

    metrics.checks.desktopOverflow = await dPage.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
    metrics.checks.desktopHistoryAnimatedCount = await dPage.evaluate(() =>
      document.querySelectorAll('[data-arrive="true"]').length,
    );

    // Popover (model picker) trigger-origin enter strip
    const pickerBtn = dPage.locator('[data-model-picker-trigger], [data-composer-model], button[aria-haspopup="dialog"]').first();
    metrics.checks.buttonPress = await dPage.evaluate(() => {
      const btn = document.querySelector('[data-slot="button"]');
      if (!btn) return null;
      const cs = getComputedStyle(btn);
      return {
        hasNvPress: btn.classList.contains('nv-press'),
        transitionProperty: cs.transitionProperty,
        transitionDuration: cs.transitionDuration,
      };
    });
    if (await pickerBtn.count()) {
      await pickerBtn.click({ force: true }).catch(() => {});
      await captureStrip(dPage, '1440-popover', [35, 110, 160]);
      metrics.checks.popover = await dPage.evaluate(() => {
        const el = document.querySelector('[data-slot="popover-content"], [data-slot="dropdown-menu-content"]');
        if (!el) return null;
        const cs = getComputedStyle(el);
        return {
          slot: el.getAttribute('data-slot'),
          animationName: cs.animationName,
          animationDuration: cs.animationDuration,
          animationTimingFunction: cs.animationTimingFunction,
          transformOrigin: cs.transformOrigin,
        };
      });
      await dPage.screenshot({ path: resolve(outDir, '1440-popover-open.png') });
      await dPage.keyboard.press('Escape');
      await dPage.waitForTimeout(220);
    }

    // Dialog (Settings via Ctrl+,) enter/exit strip
    await dPage.keyboard.press('Control+,');
    await captureStrip(dPage, '1440-dialog', [35, 120, 220]);
    metrics.checks.dialog = await dPage.evaluate(() => {
      const el = document.querySelector('[data-slot="dialog-content"]');
      const ov = document.querySelector('[data-slot="dialog-overlay"]');
      if (!el) return null;
      const cs = getComputedStyle(el);
      const ocs = ov ? getComputedStyle(ov) : null;
      const r = el.getBoundingClientRect();
      return {
        animationName: cs.animationName,
        animationDuration: cs.animationDuration,
        animationTimingFunction: cs.animationTimingFunction,
        overlayAnimation: ocs?.animationName,
        overlayDuration: ocs?.animationDuration,
        centerX: Math.round(r.left + r.width / 2),
        centerY: Math.round(r.top + r.height / 2),
        viewportCenterX: Math.round(window.innerWidth / 2),
        viewportCenterY: Math.round(window.innerHeight / 2),
      };
    });
    await dPage.screenshot({ path: resolve(outDir, '1440-dialog-open.png') });

    metrics.checks.buttonPress = await dPage.evaluate(() => {
      const btn = document.querySelector('[data-slot="button"]');
      if (!btn) return null;
      const cs = getComputedStyle(btn);
      return {
        hasNvPress: btn.classList.contains('nv-press'),
        transitionProperty: cs.transitionProperty,
        transitionDuration: cs.transitionDuration,
      };
    });

    // Dialog exit check right after Escape
    await dPage.keyboard.press('Escape');
    await dPage.waitForTimeout(40);
    metrics.checks.dialogExit = await dPage.evaluate(() => {
      const el = document.querySelector('[data-slot="dialog-content"]');
      if (!el) return { stillMounted: false };
      const cs = getComputedStyle(el);
      return { stillMounted: true, state: el.getAttribute('data-state'), animationName: cs.animationName, animationDuration: cs.animationDuration };
    });
    await dPage.waitForTimeout(240);

    // Route switch Chat -> Projects
    await dPage.goto(`${BASE_URL}/ui-v2.html#/projects`, { waitUntil: 'domcontentloaded' });
    await captureStrip(dPage, '1440-route', [30, 100, 160]);
    metrics.checks.route = await dPage.evaluate(() => {
      const el = document.querySelector('[data-route-surface]');
      if (!el) return null;
      const cs = getComputedStyle(el);
      return { surface: el.getAttribute('data-route-surface'), animationName: cs.animationName, animationDuration: cs.animationDuration };
    });

    // Streaming caret + message arrival + toast probe on loaded chat
    await dPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-1`, { waitUntil: 'networkidle' });
    await dPage.waitForTimeout(300);
    await dPage.evaluate(() => {
      const thread = document.querySelector('.thread');
      if (thread) {
        const u = document.createElement('div');
        u.className = 'group ml-auto flex max-w-4/5 min-w-0 flex-col items-end gap-1';
        u.setAttribute('data-role', 'user');
        u.innerHTML = '<div dir="auto" data-arrive="true" class="msg-u forced-outline nv-msg-in whitespace-pre-wrap break-words">Show me the new streaming caret and message arrival.</div>';
        thread.appendChild(u);

        const a = document.createElement('div');
        a.className = 'msg-a group flex min-w-0 flex-col gap-2 nv-msg-in';
        a.setAttribute('data-role', 'assistant');
        a.setAttribute('data-streaming', 'true');
        a.setAttribute('data-arrive', 'true');
        a.innerHTML = '<div dir="auto" class="break-words text-prose text-fg nv-streaming-prose"><div><p>Motion tokens are aligned to 120/180/240/320 ms with compositor-only transforms and opacity.</p></div></div>';
        thread.appendChild(a);
      }
      const vp = document.createElement('div');
      vp.setAttribute('data-slot', 'toast-viewport');
      vp.className = 'pointer-events-none fixed right-4 bottom-4 z-overlay flex w-full max-w-sm flex-col gap-2';
      vp.innerHTML = '<div role="status" data-slot="toast" data-state="open" class="nv-toast pointer-events-auto flex items-center gap-3 rounded-lg bg-popover px-3.5 py-2.5 text-sm text-fg shadow-overlay"><span class="min-w-0 flex-1">Motion preset saved</span></div>';
      document.body.appendChild(vp);
    });
    await captureStrip(dPage, '1440-chat-arrive', [30, 120, 200]);
    metrics.checks.caret = await dPage.evaluate(() => {
      const p = document.querySelector('.nv-streaming-prose p:last-child');
      if (!p) return null;
      const cs = getComputedStyle(p, '::after');
      return { content: cs.content, width: cs.width, height: cs.height, animationName: cs.animationName, animationDuration: cs.animationDuration };
    });
    metrics.checks.toast = await dPage.evaluate(() => {
      const el = document.querySelector('[data-slot="toast"]');
      if (!el) return null;
      const cs = getComputedStyle(el);
      return { animationName: cs.animationName, animationDuration: cs.animationDuration };
    });
    metrics.checks.longTasks = await dPage.evaluate(() => window.__longTasks || []);
    await dPage.screenshot({ path: resolve(outDir, '1440-toast-caret.png') });

    // Reduced-motion verification at 1440
    const rCtx = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' });
    const rPage = await rCtx.newPage();
    await stubRoutes(rPage);
    await rPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-1`, { waitUntil: 'networkidle' });
    await rPage.waitForTimeout(250);
    metrics.checks.reducedMotion = await rPage.evaluate(() => {
      const probe = document.createElement('div');
      probe.className = 'nv-msg-in';
      document.body.appendChild(probe);
      const caret = document.createElement('span');
      caret.className = 'nv-caret';
      document.body.appendChild(caret);
      const out = {
        msgAnimation: getComputedStyle(probe).animationName,
        msgDuration: getComputedStyle(probe).animationDuration,
        caretDisplay: getComputedStyle(caret).display,
        durFast: getComputedStyle(document.documentElement).getPropertyValue('--dur-fast').trim(),
      };
      probe.remove();
      caret.remove();
      return out;
    });
    await rPage.screenshot({ path: resolve(outDir, '1440-reduced-motion.png') });
    await rCtx.close();
    await dCtx.close();

    // --- MOBILE 390x844 ---
    const mCtx = await browser.newContext({ viewport: { width: 390, height: 844 }, reducedMotion: 'no-preference', hasTouch: true });
    const mPage = await mCtx.newPage();
    mPage.on('pageerror', (e) => metrics.errors.push(`mobile pageerror: ${e.message}`));
    await stubRoutes(mPage);
    await mPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-1`, { waitUntil: 'networkidle' });
    await mPage.waitForTimeout(350);
    metrics.checks.mobileOverflow = await mPage.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
    await mPage.screenshot({ path: resolve(outDir, '390-chat-idle.png') });

    const engineBtn = mPage.locator('main [data-engine-entry] button').first();
    if (await engineBtn.count()) {
      await engineBtn.click();
      await captureStrip(mPage, '390-sheet', [35, 120, 220]);
      metrics.checks.mobileDrawer = await mPage.evaluate(() => {
        const el = document.querySelector('[data-slot="drawer-content"], [data-slot="sheet-content"]');
        if (!el) return null;
        const cs = getComputedStyle(el);
        return {
          slot: el.getAttribute('data-slot'),
          animationName: cs.animationName,
          animationDuration: cs.animationDuration,
        };
      });
      await mPage.screenshot({ path: resolve(outDir, '390-sheet-open.png') });
    }
    await mCtx.close();

    writeFileSync(resolve(outDir, 'metrics.json'), JSON.stringify(metrics, null, 2));
    console.log(JSON.stringify(metrics, null, 2));
  } finally {
    await browser.close();
    await server.close();
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
