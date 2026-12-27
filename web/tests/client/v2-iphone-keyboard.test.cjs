'use strict';
// The on-screen keyboard on a phone. The numbers and the order of events were measured in Safari on an iPhone 17e (iOS 27.2 simulator): a page 699 high of which 369 stay in
// view. At the resize `innerHeight` says 369 as well; it says 699 again a frame later, and then only a `scroll` of the visual viewport is sent. jsdom lays nothing out and has
// no keyboard, so the test plays the browser.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

/** A browser whose heights the test sets; `say` sends an event of the visual viewport and lets a frame pass. */
function phone(d, { page = 699, width = 390 } = {}) {
  const heard = { resize: new Set(), scroll: new Set() };
  const now = { page, width, inner: page };
  const vv = { height: page, scale: 1, offsetTop: 0, addEventListener: (n, f) => heard[n]?.add(f), removeEventListener: (n, f) => heard[n]?.delete(f) };
  Object.defineProperty(d.w, 'visualViewport', { configurable: true, value: vv });
  Object.defineProperty(d.w, 'innerHeight', { configurable: true, get: () => now.inner });
  Object.defineProperty(d.w.document.documentElement, 'clientHeight', { configurable: true, get: () => now.page });
  Object.defineProperty(d.w.document.documentElement, 'clientWidth', { configurable: true, get: () => now.width });
  const say = async (name) => { await d.act(async () => { heard[name].forEach((f) => f()); }); await d.settle(60); };
  return { vv, now, say,
    /** Safari: the keyboard covers the page. */
    async iphoneOpens() { vv.height = 369; now.inner = 369; vv.offsetTop = 330; await say('resize'); vv.offsetTop = 0; await say('scroll'); now.inner = page; },
    async iphoneCloses() { vv.height = page; now.inner = page; await say('resize'); },
    /** Android: the page itself gets shorter. */
    async androidOpens() { vv.height = now.inner = now.page = 369; await say('resize'); },
    async androidCloses() { vv.height = now.inner = now.page = page; await say('resize'); } };
}
async function probe(d) {
  const { useKeyboardOpen } = await d.ssr('/src/v2/lib/use-keyboard-open.ts');
  const e = d.React.createElement;
  const Probe = () => e('div', null, e('output', null, useKeyboardOpen() ? 'open' : 'closed'), e('textarea'), e('input', { type: 'checkbox' }));
  await d.mount(e(Probe)); await d.settle(60);
  return () => d.q('output').textContent;
}

test('iPhone: the keyboard is seen, though innerHeight shrinks with it at the resize', async () => {
  await withDom(server, {}, async (d) => {
    const p = phone(d); const said = await probe(d);
    assert.equal(said(), 'closed');
    await d.act(async () => { d.q('textarea').focus(); }); await d.settle(60);
    assert.equal(said(), 'closed', 'a box in focus alone is no keyboard (one of glass on the desk)');
    await p.iphoneOpens(); assert.equal(said(), 'open');
    await p.iphoneCloses(); assert.equal(said(), 'closed');
  });
});

test('Android: the page itself gets shorter; without a text field in focus that is a smaller window, not a keyboard', async () => {
  await withDom(server, {}, async (d) => {
    const p = phone(d); const said = await probe(d);
    await p.androidOpens(); assert.equal(said(), 'closed', 'nothing in focus');
    await d.act(async () => { d.q('input').focus(); }); await d.settle(60);
    assert.equal(said(), 'closed', 'a checkbox brings no keyboard');
    await d.act(async () => { d.q('textarea').focus(); }); await d.settle(60);
    assert.equal(said(), 'open');
    await p.androidCloses(); assert.equal(said(), 'closed');
    // Turned on its side: another width, another height; the tall one doesn't count any more.
    p.now.width = 844; p.vv.height = p.now.inner = p.now.page = 340; await p.say('resize');
    assert.equal(said(), 'closed');
  });
});

test('turned on its side: the visible part is told first, the page\'s new height after it, with the window\'s own resize', async () => {
  await withDom(server, {}, async (d) => {
    const p = phone(d); const said = await probe(d);
    p.vv.height = 340; await p.say('resize');
    assert.equal(said(), 'open', 'for that moment it looks like a keyboard');
    Object.assign(p.now, { page: 340, inner: 340, width: 844 });
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('resize')); }); await d.settle(60);
    assert.equal(said(), 'closed', 'and the bar is there');
  });
});

test('zoomed in with two fingers: only what covers the page counts', async () => {
  await withDom(server, {}, async (d) => {
    const p = phone(d); const said = await probe(d);
    Object.assign(p.vv, { height: 349.5, scale: 2 }); await p.say('resize');
    assert.equal(said(), 'closed');
    Object.assign(p.vv, { height: 184.5, scale: 2 }); await p.say('resize');
    assert.equal(said(), 'open', 'zoomed, with the keyboard');
  });
});

const meter = (percent) => ({ model: 'synthetic', limit: 1000, limitSource: 'x', used: percent * 10, reserve: 100, safety: 50, threshold: 800, updatedAt: 1, parts: [], historyCount: 0, compactedAt: null, covered: 0 });
test('the chat memory says while the keyboard is open which line of it may stay', async () => {
  await withDom(server, {}, async (d) => {
    const p = phone(d); const { ContextMeter } = await d.ssr('/src/v2/components/ContextMeter.tsx');
    const state = (level, percent, compactable) => ({ view: { meter: meter(percent), used: percent * 10, percent, level, live: false }, show: true, compactable, busy: false, status: '', failed: false, compact: async () => {} });
    const row = () => d.q('[data-context-meter]');
    await d.mount(d.React.createElement(ContextMeter, { state: state('ok', 39, true) })); await d.settle(60);
    assert.equal(row().hasAttribute('data-under-keyboard'), false);
    await p.iphoneOpens();
    assert.equal(row().dataset.underKeyboard, 'compact'); assert.equal(row().dataset.contextMeter, 'ok');
    await d.mount(d.React.createElement(ContextMeter, { state: state('full', 97, false) }));
    assert.equal(row().dataset.underKeyboard, 'say'); assert.ok(row().querySelector('[data-memory-says]').textContent);
    await p.iphoneCloses();
    assert.equal(row().hasAttribute('data-under-keyboard'), false, 'and all of it is there again');
  });
  const css = fs.readFileSync(path.join(__dirname, '../../src/v2/tokens.css'), 'utf8');
  assert.match(css, /@media \(max-width: 767px\) \{\s*\[data-context-meter\]\[data-under-keyboard\]:not\(\[data-context-meter="full"\]\) \{ display: none \}/);
  assert.match(css, /\[data-under-keyboard="say"\] > div:first-child \{ display: none \}/);
});

test('Chat: the talk stays at its end when the page gets shorter, and where he reads when he has gone up', async () => {
  const history = Array.from({ length: 6 }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: `Line ${i}` }));
  const handler = (rel) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', name: 'Synthetic' }] };
    if (rel === '/api/features') return { flags: {} };
    if (rel === '/api/chats/c1/history') return { history, revision: 'r1', archived: 0 };
    if (rel === '/api/models/installed') return [];
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    phone(d);
    const watched = new Map();
    global.ResizeObserver = d.w.ResizeObserver = class { constructor(f) { this.f = f; this.on = new Set(); } observe(el) { this.on.add(el); watched.set(this, this.on); } unobserve(el) { this.on.delete(el); } disconnect() { this.on.clear(); watched.delete(this); } };
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => d.text().includes('Line 5'), { what: 'the talk' });
    // The page that scrolls is the one that holds the lines and is watched together with what is in it.
    const talk = [...watched.values()].flatMap((s) => [...s]).find((el) => el.matches('[data-slot="scroll-area-viewport"]') && el.textContent.includes('Line 5'));
    assert.ok(talk, 'the page that scrolls is watched itself, not only what is in it');
    const at = { height: 446, top: 641 };
    Object.defineProperty(talk, 'scrollHeight', { configurable: true, get: () => 1087 });
    Object.defineProperty(talk, 'clientHeight', { configurable: true, get: () => at.height });
    Object.defineProperty(talk, 'scrollTop', { configurable: true, get: () => at.top, set: (v) => { at.top = Math.max(0, Math.min(v, 1087 - at.height)); } });
    const scrolled = () => d.act(async () => { talk.dispatchEvent(new d.w.Event('scroll', { bubbles: true })); });
    const shorter = () => d.act(async () => { at.height = 172; for (const [ro, on] of [...watched]) if (on.has(talk)) ro.f([{ target: talk, contentRect: { width: 390, height: 172 } }], ro); });
    await scrolled(); await shorter();
    assert.equal(at.top, 915, 'at its end still');
    at.height = 446; at.top = 300; await scrolled(); at.top = 200; await scrolled(); await shorter();
    assert.equal(at.top, 200, 'he reads further up: nothing moves');
  });
});

test('New chat: a starter in focus is brought back into view when the room changes, and nothing else is moved', async () => {
  await withDom(server, {}, async (d) => {
    const { homeBoxHeight } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const was = global.ResizeObserver, watched = [];
    let changed = () => {};
    global.ResizeObserver = class { constructor(f) { changed = f; } observe(el) { watched.push(el.id); } disconnect() { watched.length = 0; } };
    try {
      d.w.document.body.insertAdjacentHTML('beforeend', '<div id="room" data-home-docked=""><div><div id="box" class="home-box"><textarea id="draft"></textarea></div><ul class="suggest"><li><button id="starter">A</button></li></ul></div></div><ul class="suggest"><li><button id="elsewhere">B</button></li></ul>');
      const el = (id) => d.w.document.getElementById(id), moved = [];
      for (const id of ['draft', 'starter', 'elsewhere']) el(id).scrollIntoView = (how) => { moved.push([id, how]); };
      const stop = homeBoxHeight(el('box'));
      assert.deepEqual(watched, ['box', 'room'], 'the box, and the room it stands in');
      for (const [id, want] of [['draft', []], ['elsewhere', []], ['starter', [['starter', { block: 'nearest' }]]]]) {
        el(id).focus();
        moved.length = 0;
        changed();
        assert.deepEqual(moved, want, id);
      }
      stop();
      assert.deepEqual(watched, []);
    } finally { global.ResizeObserver = was; }
  });
});
