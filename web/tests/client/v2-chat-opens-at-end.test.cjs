'use strict';
// A long chat opens at its end. Traced in Safari (iPhone 17e, iOS 27.2 simulator), a chat of 300 messages, 82904 high: the page jumps to its end while 423 of it are in view
// (82481); the line about the chat's memory comes and leaves 308; only then the browser sends a scroll event, from 82481 or, when the page was 429 high for a moment, from 82475.
// Both were taken for the reader's: the chat stood 115 or 121 above its end and followed nothing any more. jsdom lays nothing out, so the test plays the browser.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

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
const ALL = 82904;
/** An open chat whose heights the test sets. `grew` is what the page hears when something in the talk has another height. */
async function open(d) {
  const watched = new Map();
  global.ResizeObserver = d.w.ResizeObserver = class { constructor(f) { this.f = f; this.on = new Set(); } observe(el) { this.on.add(el); watched.set(this, this.on); } unobserve(el) { this.on.delete(el); } disconnect() { this.on.clear(); watched.delete(this); } };
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.waitFor(() => d.text().includes('Line 5'), { what: 'the talk' });
  const talk = d.qa('[data-slot="scroll-area-viewport"]').find((el) => el.textContent.includes('Line 5'));
  const at = { high: 423, top: 0 };
  Object.defineProperty(talk, 'scrollHeight', { configurable: true, get: () => ALL });
  Object.defineProperty(talk, 'clientHeight', { configurable: true, get: () => at.high });
  Object.defineProperty(talk, 'scrollTop', { configurable: true, get: () => at.top, set: (v) => { at.top = Math.max(0, Math.min(v, ALL - at.high)); } });
  return { at, talk, end: () => ALL - at.high,
    grew: () => d.act(async () => { for (const [ro, on] of [...watched]) if ([...on].some((el) => el !== talk && talk.contains(el))) ro.f([], ro); }),
    scrolled: () => d.act(async () => { talk.dispatchEvent(new d.w.Event('scroll', { bubbles: true })); }) };
}

for (const [name, place] of [['where the jump put it', 82481], ['cut by 6 px in between', 82475]]) {
  test(`the page has become shorter before the scroll event comes, ${name}: it still goes to its end, and follows`, async () => {
    await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
      const p = await open(d);
      await p.grew(); assert.equal(p.at.top, 82481, 'at the end of the page as it is then');
      p.at.high = 308; p.at.top = place; await p.scrolled();
      assert.equal(p.at.top, 82596, 'at the end of the shorter page');
      await p.scrolled(); await p.grew(); assert.equal(p.at.top, p.end(), 'and it follows');
      assert.equal(d.q('[aria-label="Jump to latest"]'), null, 'nothing says that there is more below');
    });
  });
}

test('he moves in that very moment: he stays where he went', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const p = await open(d);
    await p.grew(); p.at.high = 308; p.at.top = 82300; await p.scrolled();
    assert.equal(p.at.top, 82300);
    await p.grew(); await p.scrolled(); await p.grew();
    assert.equal(p.at.top, 82300, 'and nothing takes him down again');
    assert.ok(d.q('[aria-label="Jump to latest"]'), 'the way down is offered');
  });
});

test('his finger pulls by a few pixels only, in that very moment: he stays too', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const p = await open(d); await p.grew();
    const finger = (type, y) => d.act(async () => { const e = new d.w.Event(type, { bubbles: true, cancelable: true }); Object.defineProperty(e, 'touches', { value: [{ clientY: y }] }); p.talk.dispatchEvent(e); });
    await finger('touchstart', 200); await finger('touchmove', 212);
    p.at.high = 308; p.at.top = 82469; await p.scrolled(); await p.grew();
    assert.equal(p.at.top, 82469);
  });
});

test('a page of the same height that stands elsewhere: that was him', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const p = await open(d); await p.grew(); await p.scrolled();
    p.at.top = 82281; await p.scrolled(); await p.grew();
    assert.equal(p.at.top, 82281);
  });
});

test('the same height, and he stands 40 px further up, still near the end: that was him too, he stays there', async () => {
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const p = await open(d); await p.grew(); await p.scrolled();
    p.at.top = 82441; await p.scrolled();
    assert.equal(p.at.top, 82441);
  });
});
