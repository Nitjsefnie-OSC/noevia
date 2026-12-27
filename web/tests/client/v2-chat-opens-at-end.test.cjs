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
  const at = { high: 423, top: 0, all: ALL };
  Object.defineProperty(talk, 'scrollHeight', { configurable: true, get: () => at.all });
  Object.defineProperty(talk, 'clientHeight', { configurable: true, get: () => at.high });
  Object.defineProperty(talk, 'scrollTop', { configurable: true, get: () => at.top, set: (v) => { at.top = Math.max(0, Math.min(v, at.all - at.high)); } });
  return { at, talk, end: () => at.all - at.high,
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

/** A question much longer than the page, as the page finds it: its beginning at `from`, its end at `to`. */
function asked(d, p, from, to) {
  const card = d.w.document.createElement('div'); card.dataset.asks = 'q1';
  for (const [name, y] of [['data-request-start', from], ['data-request-end', to]]) { const mark = d.w.document.createElement('span'); mark.setAttribute(name, ''); mark.getBoundingClientRect = () => ({ top: y - p.at.top, bottom: y + 1 - p.at.top }); card.append(mark); }
  p.talk.firstElementChild.append(card);
}
const wheelUp = (d, p) => d.act(async () => { p.talk.dispatchEvent(new d.w.WheelEvent('wheel', { deltaY: -40, bubbles: true, cancelable: true })); });

test('a long question comes while he reads further up, and he goes to its end by himself: what changes in the talk afterwards leaves him there', async () => {
  for (const how of ['past its beginning', 'straight to its end', 'with "Jump to latest"']) await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const p = await open(d);
    await p.grew(); await wheelUp(d, p); p.at.top = 70000; await p.scrolled();
    asked(d, p, 80000, ALL - 60); await p.grew();
    assert.equal(p.at.top, 70000, 'it comes, and he stays where he reads');
    if (how === 'past its beginning') { p.at.top = 79900; await p.scrolled(); p.at.top = 81000; await p.scrolled(); }
    if (how.startsWith('with')) { p.talk.scrollTo = ({ top }) => { p.talk.scrollTop = top; }; await d.click(d.q('[aria-label="Jump to latest"]')); } else p.at.top = p.end();
    await p.scrolled();
    for (let i = 0; i < 3; i += 1) { await p.grew(); await p.scrolled(); assert.equal(p.at.top, p.end(), `${how}: at its end, where the answers are`); }
  });
});

test('he follows the talk when a long question comes: he is met at its beginning, also when a little of that is in view already', async () => {
  // The second time the page gets shorter in the same moment (a line above the box), and its own scroll event comes first.
  for (const [from, high] of [[ALL + 10, 423], [ALL - 5, 423], [ALL - 60, 380]]) await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const p = await open(d);
    await p.grew(); await p.scrolled();
    p.at.all = ALL + 1500; asked(d, p, from, ALL + 1440);
    if (high !== p.at.high) { p.at.high = high; await p.scrolled(); }
    await p.grew();
    assert.equal(p.at.top, from - 12);
    await p.scrolled(); await p.grew(); assert.equal(p.at.top, from - 12, 'and stays there');
  });
});
