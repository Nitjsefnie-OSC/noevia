'use strict';
// Shared by the v2 admin and approvals tests: jsdom rendered through Vite's SSR pipeline with a fetch stub that
// records every request. jsdom is not a real browser: layout, focus rings and real network timing are not covered.
const path = require('node:path');
const { Worker } = require('node:worker_threads');
const ROOT = path.join(__dirname, '..', '..');

async function startServer() {
  const { createServer } = require('./vite-ssr-server.cjs');
  return createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
}

// Hard guards so a runaway test can never take the host down: a memory cap for the whole test process (checked every second on both the main loop and an unstarvable watchdog thread, both unref'd so they never keep the process alive)
// and a deadline for each withDom body (shorter than the runner's 120 s --test-timeout, so the DOM is unmounted and timers cleared before the runner gives up).
const RSS_CAP_MB = Number(process.env.NOEVIA_TEST_RSS_MB) || 3072;
const BODY_DEADLINE_MS = Number(process.env.NOEVIA_TEST_BODY_MS) || 100000;
const MAX_REQUESTS = Number(process.env.NOEVIA_TEST_MAX_REQUESTS) || 5000;
let guard = null;
let guardWorker = null;
// What the process is doing right now, so a tripped guard names the culprit: the caller of the open withDom, and how many requests its fetch stub has recorded.
const running = new Set();
// A React act() livelock on fast usePolled intervals keeps the main thread busy for ever, so the interval above never runs; this thread does not share that loop.
const WATCHDOG_SRC = `'use strict';
const { workerData } = require('node:worker_threads');
const fs = require('node:fs');
setInterval(() => {
  const mb = Math.round(process.memoryUsage().rss / 1048576);
  if (mb > workerData.capMb) {
    try { fs.writeSync(2, \`test memory guard (watchdog thread): \${mb} MB resident is over the \${workerData.capMb} MB cap; killing pid \${workerData.pid}\\n\`); } catch {}
    process.kill(workerData.pid, 'SIGKILL');
  }
}, 1000);
`;
function startMemoryGuard() {
  if (guard) return;
  guard = setInterval(() => {
    const mb = Math.round(process.memoryUsage().rss / 1048576);
    if (mb > RSS_CAP_MB) { const what = [...running].map((r) => `${r.where} (${r.requests.length} requests, ${Math.round((Date.now() - r.at) / 1000)} s open)`).join('; ') || 'no DOM open';
      process.stderr.write(`test memory guard: ${mb} MB resident is over the ${RSS_CAP_MB} MB cap; open: ${what}; stopping this test process\n`); process.exit(1); }
  }, 1000);
  guard.unref();
  if (!guardWorker) {
    try {
      guardWorker = new Worker(WATCHDOG_SRC, { eval: true, execArgv: [], workerData: { capMb: RSS_CAP_MB, pid: process.pid } });
      guardWorker.unref();
    } catch { /* fall back to the main-thread interval if a worker cannot be created */ }
  }
}

const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

/** `handler(rel, method, body, requests)` returns a Response, a plain object (sent as JSON) or undefined (404). */
async function withDom(server, { role = 'admin', hash = '#/chat', search = '', handler = () => undefined, language = 'en-GB' } = {}, fn) {
  startMemoryGuard();
  const { JSDOM } = require('jsdom');
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url: `http://localhost/ui-v2.html${search}${hash}`, pretendToBeVisual: true });
  const w = dom.window;
  // The browser language decides the interface language when the account has no saved choice. jsdom says en-US; these tests read British English unless one asks otherwise.
  Object.defineProperty(w.navigator, 'languages', { value: [language], configurable: true });
  Object.defineProperty(w.navigator, 'language', { value: language, configurable: true });
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  w.HTMLElement.prototype.scrollIntoView = () => {};
  // jsdom has no layout: everything lies at 0 and has no height. The marks of a permission question stand where he would see them, the beginning at 100 and the end at
  // `w.endAt`; a test that holds the end back puts it far below (v2-project-world.cjs, standInView). What holds them is as high as the window.
  w.endAt = 400;
  w.HTMLElement.prototype.getBoundingClientRect = function () {
    const y = this.matches('[data-action-end], [data-request-end]') ? w.endAt : this.matches('[data-request-start]') ? 100 : null;
    if (y === null && this.querySelector('[data-action-end], [data-request-end], [data-request-start]')) return { x: 0, y: 0, left: 0, top: 0, right: 300, bottom: w.innerHeight, width: 300, height: w.innerHeight };
    return y === null ? w.Element.prototype.getBoundingClientRect.call(this) : { x: 0, y, left: 0, top: y, right: 300, bottom: y + 1, width: 300, height: 1 };
  };
  w.HTMLElement.prototype.hasPointerCapture = () => false;
  w.HTMLElement.prototype.releasePointerCapture = () => {};
  const saved = {};
  const rafIds = new Set();
  const domNames = Object.getOwnPropertyNames(w).filter((k) => /^(HTML|SVG)\w*Element$|^(Element|Node|Event|MouseEvent|KeyboardEvent|MutationObserver|DocumentFragment|CustomEvent|FocusEvent|StorageEvent|HashChangeEvent|PointerEvent|File|FileReader|NodeFilter)$/.test(k));
  const names = ['window', 'document', 'localStorage', 'sessionStorage', 'navigator', 'fetch', 'Headers', 'ResizeObserver', 'IntersectionObserver', 'IS_REACT_ACT_ENVIRONMENT', 'getComputedStyle', 'CSS', 'requestAnimationFrame', 'cancelAnimationFrame', ...domNames];
  for (const k of names) saved[k] = Object.getOwnPropertyDescriptor(global, k);
  Object.assign(global, { CSS: w.CSS || { escape: (v) => String(v).replace(/["\\]/g, '\\$&'), supports: () => true }, window: w, document: w.document, localStorage: w.localStorage, sessionStorage: w.sessionStorage, Headers: w.Headers, ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true, getComputedStyle: w.getComputedStyle.bind(w), requestAnimationFrame: (f) => { const id = setTimeout(() => { rafIds.delete(id); f(performance.now()); }, 16); rafIds.add(id); return id; }, cancelAnimationFrame: (id) => { rafIds.delete(id); clearTimeout(id); } });
  // jsdom has no layout. The end of a permission card is in view at once here; a test about that holds it back with an observer of its own. Everything else is out of view.
  global.IntersectionObserver = class { constructor(cb) { this.cb = cb; } observe(el) { this.cb([{ target: el, isIntersecting: el.hasAttribute('data-request-end') || el.hasAttribute('data-request-start') }]); } unobserve() {} disconnect() {} };
  Object.defineProperty(global, 'navigator', { value: w.navigator, configurable: true, writable: true });
  for (const k of domNames) Object.defineProperty(global, k, { value: w[k], configurable: true, writable: true });
  const requests = [];
  global.fetch = async (input, init = {}) => {
    const rel = String(input).replace(/^https?:\/\/[^/]+/, '');
    const method = (init.method || 'GET').toUpperCase();
    let body;
    try { body = init.body ? JSON.parse(init.body) : undefined; } catch { body = init.body; }
    if (requests.length >= MAX_REQUESTS) throw new Error(`withDom fetch exceeded ${MAX_REQUESTS} requests (last: ${method} ${rel}); possible runaway poll`);
    requests.push({ url: rel, method, body });
    const out = await handler(rel, method, body, requests);
    if (out instanceof Response) return out;
    return out === undefined ? json({}, 404) : json(out);
  };
  const React = require('react');
  const { createRoot } = require('react-dom/client');
  const { act } = React;
  const root = createRoot(w.document.getElementById('root'));
  const ssr = (p) => server.ssrLoadModule(p);
  // The tab's account binding is module state that outlives one test's window: a test starts as a tab that is bound to nobody (#1643).
  (await ssr('/src/shared/account-session.ts')).releaseTabAccount();
  // Whether this server has the coding-agent list is module state too (#4009): each test starts by not knowing.
  (await ssr('/src/shared/harnesses-api.ts')).resetHarnessesProbe();
  // How long the end of a question must stay in view: no time at all here, v2-seen-to-the-end.test.cjs has the real one.
  (await ssr('/src/v2/components/use-seen.ts')).HOLD.ms = 0;
  // The same for how long a button must stand still before a press counts: v2-half-second.test.cjs has the real one.
  (await ssr('/src/v2/lib/answer-guard.ts')).ARM.ms = 0;
  const { SessionContext } = await ssr('/src/v2/data/session.tsx');
  const { ShellContext } = await ssr('/src/v2/shell/shell-context.tsx');
  const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
  const session = { user: { id: 'u1', username: 'someone', displayName: 'Someone', role }, signOut: async () => {}, setDiaryEnabled() {} };
  // The real SessionProvider tells the Code request helpers who this is; the harness mounts the context directly, so it does the same.
  (await ssr('/src/shared/code/api.ts')).setCodeActor(role === 'admin');
  const settle = async (ms = 60) => {
    await act(async () => { await new Promise((r) => setTimeout(r, ms)); });
    // A screen fetched on first use (React.lazy, src/v2/shell/lazy.tsx) shows its Loading note until its chunk arrives; on a busy machine that takes longer than any fixed pause.
    for (let i = 0; i < 120 && w.document.querySelector('[data-lazy-loading]'); i++) await act(async () => { await new Promise((r) => setTimeout(r, 25)); });
  };
  // Wait for an outcome instead of sleeping a fixed time: a loaded build machine runs lazy chunks and retry timers late (#160).
  // Returns the first truthy value of `check()`; throws after `timeout` ms so a real failure still reads as one.
  // Measured by performance.now(): a test may stop `Date`, and by a stopped clock a failing wait would never end.
  const waitFor = async (check, { timeout = 15000, interval = 50, what = 'the expected state' } = {}) => {
    for (const end = performance.now() + timeout; ; ) {
      const v = check();
      if (v) return v;
      if (performance.now() >= end) throw new Error(`timed out after ${timeout} ms waiting for ${what}`);
      await settle(interval);
    }
  };
  const mount = async (el) => { await act(async () => { root.render(React.createElement(SessionContext.Provider, { value: session }, React.createElement(ShellContext.Provider, { value: shell }, el))); }); if (w.document.querySelector('[data-lazy-loading]')) await settle(0); };
  const q = (sel) => w.document.querySelector(sel);
  const qa = (sel) => [...w.document.querySelectorAll(sel)];
  const byText = (sel, text) => qa(sel).find((n) => n.textContent.includes(text));
  const click = async (el) => { await act(async () => { el.dispatchEvent(new w.MouseEvent('click', { bubbles: true, cancelable: true })); }); if (w.document.querySelector('[data-lazy-loading]')) await settle(0); };
  const setValue = (el, value) => act(async () => {
    const proto = el instanceof w.HTMLTextAreaElement ? w.HTMLTextAreaElement.prototype : w.HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, value);
    el.dispatchEvent(new w.Event('input', { bubbles: true }));
  });
  const entry = { where: (new Error().stack.split('\n').find((l, i) => i > 1 && !l.includes('v2-dom-harness')) || '').trim(), requests, at: Date.now() };
  running.add(entry);
  let deadline;
  try {
    const stop = new Promise((_, reject) => { deadline = setTimeout(() => reject(new Error(`withDom body ran longer than ${BODY_DEADLINE_MS} ms`)), BODY_DEADLINE_MS); });
    return await Promise.race([fn({ React, ssr, mount, settle, waitFor, q, qa, byText, click, setValue, text: () => w.document.body.textContent, requests, w, act }), stop]);
  } finally {
    clearTimeout(deadline);
    running.delete(entry);
    for (const id of rafIds) clearTimeout(id);
    rafIds.clear();
    // A bounded unmount: a livelocked act() must not hold the teardown (and with it the whole test process) for ever.
    let unmountTimer;
    try {
      await Promise.race([act(async () => { root.unmount(); }), new Promise((resolve) => { unmountTimer = setTimeout(resolve, 5000); })]);
    } catch { /* go on to the window teardown so timers and the DOM cannot leak */ } finally { clearTimeout(unmountTimer); }
    for (const id of rafIds) clearTimeout(id);
    rafIds.clear();
    for (const [k, d] of Object.entries(saved)) { if (d) Object.defineProperty(global, k, d); else delete global[k]; }
    dom.window.close();
  }
}

module.exports = { startServer, withDom, json, RSS_CAP_MB, BODY_DEADLINE_MS, MAX_REQUESTS };
