'use strict';
// "Seen" means the beginning and the end (Security, Dec 25, 2026): each really before him, both asked for anew when anything changes, and a long question met at its
// beginning, unless he reads elsewhere. jsdom has no layout: the places are said here, the times are the app's own. With a real layout: qa/v2-real-gate.cjs, [begin].
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { openCode } = require('./v2-project-world.cjs');
const { task, APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

/** A row above, a beginning, a text of `long`, an end, a row below; the view is 600 high and `scrolled`. */
const page = (fn, { noStart = false, nested = false } = {}) => withDom(server, {}, async (d) => {
  const { useSeen, HOLD, showStart } = await d.ssr('/src/v2/components/use-seen.ts');
  const real = globalThis.IntersectionObserver; HOLD.ms = 150;
  const w = { long: 1500, scrolled: 0, on: null, showStart }; const watching = new Set();
  const place = (el) => (el.dataset?.mark === 'start' ? 100 - w.scrolled : 101 + w.long - w.scrolled);
  const inView = (el) => place(el) >= 0 && place(el) <= 600;
  globalThis.IntersectionObserver = class { constructor(cb) { this.cb = cb; } observe(el) { this.el = el; watching.add(this); this.cb([{ isIntersecting: inView(el) }]); } disconnect() { watching.delete(this); } };
  d.w.innerHeight = 600;
  d.w.HTMLElement.prototype.getBoundingClientRect = function () { if (!this.dataset?.mark) return { left: 0, top: 0, width: 0, height: 0, right: 0, bottom: 0 }; const y = place(this); return { left: 0, right: 300, width: 300, top: y, bottom: y + 1, height: 1 }; };
  d.w.document.elementFromPoint = (x, y) => (w.on ? w.on(x, y) : null) ?? d.q('[data-text]');
  const E = d.React.createElement;
  const Page = ({ id, text }) => { const start = d.React.useRef(null), end = d.React.useRef(null); const seen = useSeen(id, end, false, start); return E('div', null, E('header', null, E('b', null, 'Title')), noStart ? null : nested ? E('div', null, E('span', { ref: start, 'data-mark': 'start' })) : E('span', { ref: start, 'data-mark': 'start' }), E('p', { 'data-text': '' }, text), E('span', { ref: end, 'data-mark': 'end' }), E('div', { 'data-row': '' }, E('button', null, 'Allow')), E('output', null, seen)); };
  w.draw = (id, text = 'words') => d.mount(E(Page, { id, text }));
  w.says = () => d.q('output').textContent;
  w.to = async (y, wait = 450) => { w.scrolled = y; await d.act(async () => { d.q('output').parentElement.dispatchEvent(new d.w.Event('scroll')); for (const o of [...watching]) o.cb([{ isIntersecting: inView(o.el) }]); }); await d.settle(wait); };
  try { await w.draw('q1'); await fn(d, w); } finally { HOLD.ms = 0; globalThis.IntersectionObserver = real; }
});

test('longer than the view: neither end alone is enough, in either order', async () => {
  await page(async (d, w) => {
    await w.to(0); assert.equal(w.says(), 'below');
    await w.to(500); assert.equal(w.says(), 'below', 'the middle');
    await w.to(1200); assert.equal(w.says(), 'seen', 'the beginning, then the end');
    await w.to(0); assert.equal(w.says(), 'seen', 'scrolling takes nothing back');
    await w.draw('q2'); await w.to(1200); assert.equal(w.says(), 'above', 'the next question, at its end');
    await w.to(0, 60); assert.equal(w.says(), 'above', 'a moment is not enough');
    await d.settle(450); assert.equal(w.says(), 'seen');
  });
});

test('what fits is seen by itself, with nothing said before; a mark that is missing is a beginning nobody saw', async () => {
  await page(async (d, w) => {
    w.long = 200; await w.draw('q2');
    const said = new Set(); for (let i = 0; i < 12; i += 1) { said.add(w.says()); await d.settle(40); }
    assert.deepEqual([...said], ['unknown', 'seen']);
  });
  await page(async (d, w) => { w.long = 200; await w.to(0); assert.equal(w.says(), 'below'); }, { noStart: true });
});

test('the beginning under a header, the keyboard or a button is not in view', async () => {
  await page(async (d, w) => {
    w.long = 200;
    for (const over of [() => d.q('header b'), () => d.q('[data-row] button'), (x) => (x > 140 && x < 160 ? d.q('[data-row] button') : null)]) {
      w.on = (x, y) => (y < 130 ? over(x) : null);
      await w.draw(`q${String(over)}`); await w.to(0);
      assert.equal(w.says(), 'above', String(over));
      w.on = null; await d.settle(450);
      assert.equal(w.says(), 'seen', String(over));
    }
    Object.defineProperty(d.w, 'visualViewport', { configurable: true, value: { offsetTop: 150, height: 450, scale: 1, addEventListener() {}, removeEventListener() {} } });
    await w.draw('q9'); await w.to(0); assert.equal(w.says(), 'above', 'a keyboard pushed the page up: its beginning is off the screen');
  });
});

test('"It begins further up" brings the beginning right under what lies over it at the top, with nothing moved but the scrolling', async () => {
  await page(async (d, w) => {
    const box = d.w.document.createElement('div'); box.style.overflowY = 'auto';
    const root = d.q('[data-text]').parentElement; root.parentElement.insertBefore(box, root); box.append(root);
    Object.defineProperty(box, 'clientHeight', { value: 600 });
    let whole = (v) => v;
    Object.defineProperty(box, 'scrollTop', { get: () => w.scrolled, set: (v) => { w.scrolled = whole(v); } });
    box.getBoundingClientRect = () => ({ top: 0, bottom: 600, height: 600, left: 0, right: 300, width: 300 });
    d.q('header').getBoundingClientRect = () => ({ top: 0, bottom: 560, height: 560, left: 0, right: 300, width: 300 });
    w.on = (x, y) => (y < 560 ? d.q('header b') : null);
    d.w.HTMLElement.prototype.scrollIntoView = function () { w.scrolled += place(this) - 300; };
    const place = (el) => el.getBoundingClientRect().top;
    await d.act(async () => w.showStart(d.q('[data-mark="start"]'), d.q('[data-mark="end"]')));
    assert.equal(place(d.q('[data-mark="start"]')), 560);
    assert.equal(box.dataset.questionRoom, undefined);
    // No place for it anywhere: the page stays as it stood. Anything else takes the row with "Decline" out of sight.
    w.on = () => d.q('header b'); w.scrolled = 700;
    await d.act(async () => w.showStart(d.q('[data-mark="start"]'), d.q('[data-mark="end"]')));
    assert.deepEqual([w.scrolled, box.dataset.questionRoom], [700, undefined]);
    // 32 px are left above the row of buttons, room for the first line only right at the top; and the browser scrolls to whole pixels, so the mark can stand a little above that.
    const row = d.q('[data-row] button');
    w.on = (x, y) => (y >= 32 ? row : null);
    whole = (v) => Math.round(v) + 0.4;
    await d.act(async () => w.showStart(d.q('[data-mark="start"]'), d.q('[data-mark="end"]')));
    assert.ok(Math.abs(place(d.q('[data-mark="start"]'))) < 1, `${place(d.q('[data-mark="start"]'))}`);
  });
});

test('other words or another shape: both go back to no', async () => {
  await page(async (d, w) => {
    await w.to(0); await w.to(1200); assert.equal(w.says(), 'seen');
    await w.draw('q1', 'other'); await d.settle(450); assert.equal(w.says(), 'above', 'other words, and he stands at their end');
    await w.to(0); assert.equal(w.says(), 'seen');
    w.long = 1700; await d.settle(450); assert.equal(w.says(), 'below', 'it grew, and he stands at its beginning');
    await w.to(1400); assert.equal(w.says(), 'seen');
    d.w.innerWidth = 844; await d.act(async () => d.w.dispatchEvent(new d.w.Event('resize'))); await d.settle(450);
    assert.equal(w.says(), 'above', 'turned');
  });
});

test('the marks may stand at different depths (Code): other words between them, just as long, are noticed', async () => {
  await page(async (d, w) => {
    w.long = 200; await w.draw('q2'); await d.settle(450); assert.equal(w.says(), 'seen');
    w.long = 1500; await w.draw('q3'); await w.to(0); await w.to(1200); assert.equal(w.says(), 'seen');
    await d.act(async () => { d.q('[data-text]').firstChild.data = 'cords'; await new Promise((r) => setTimeout(r, 20)); }); await d.settle(300);
    assert.equal(w.says(), 'above');
    await d.act(async () => { d.q('header b').textContent = 'Other'; await new Promise((r) => setTimeout(r, 20)); });
    await w.to(0); assert.equal(w.says(), 'seen');
    await d.act(async () => { d.q('header b').textContent = 'Again'; await new Promise((r) => setTimeout(r, 20)); });
    assert.equal(w.says(), 'seen', 'what stands before the beginning is no part of it');
  }, { nested: true });
});

test('a long question is met at its beginning, once; what fits, and what is out of the way, moves nothing', async () => {
  await withDom(server, {}, async (d) => {
    const { askAtStart } = await d.ssr('/src/v2/lib/ask-at-start.ts');
    const box = d.w.document.createElement('div'); let high = 4000;
    Object.defineProperty(box, 'clientHeight', { value: 600 }); Object.defineProperty(box, 'scrollHeight', { get: () => high });
    box.getBoundingClientRect = () => ({ top: 50 });
    const put = (id, from, to, mark = 'data-request-end') => {
      const card = d.w.document.createElement('div'); card.dataset.asks = id;
      for (const [name, y] of [['data-request-start', from], [mark, to]]) { const s = d.w.document.createElement('span'); s.setAttribute(name, ''); s.getBoundingClientRect = () => ({ top: 50 + y - box.scrollTop }); card.append(s); }
      box.append(card); return card;
    };
    const met = new Set();
    put('long', 2000, 3900, 'data-action-end'); box.scrollTop = 100;
    assert.equal(askAtStart(box, met), true); assert.equal(box.scrollTop, 1988);
    box.scrollTop = 3400; assert.equal(askAtStart(box, met), false, 'once'); assert.equal(box.scrollTop, 3400);
    box.replaceChildren(); put('fits', 3500, 3900); assert.equal(askAtStart(box, met), false);
    box.replaceChildren(); put('long ago', 100, 1900); assert.equal(askAtStart(box, met), false, 'the end of the page shows none of it');
    box.replaceChildren(); delete put('answered', 2000, 3900).dataset.asks; assert.equal(askAtStart(box, met), false);
    assert.equal(box.scrollTop, 3400);
  });
});

test('whoever stood at the end when a question came still counts as there: the room for the bars and the box goes away with it, and is no reading further up', async () => {
  await withDom(server, {}, async (d) => {
    const { belowHim, talkHeight } = await d.ssr('/src/v2/lib/ask-at-start.ts');
    const box = d.w.document.createElement('div'); d.w.document.body.append(box); let room = 220; const talk = { high: 2000 };
    Object.defineProperty(box, 'clientHeight', { get: () => 580 + room }); Object.defineProperty(box, 'scrollHeight', { get: () => talk.high + room });
    box.style.padding = '60px 0 160px';
    const was = talkHeight(box); assert.equal(was, 2000);
    for (const [up, below] of [[0, 0], [400, 400]]) {
      room = 220; box.style.padding = '60px 0 160px'; talk.high = 2000; box.scrollTop = box.scrollHeight - box.clientHeight - up; assert.equal(belowHim(box, was), below);
      room = 0; box.style.padding = '0px'; talk.high = 2600; assert.equal(belowHim(box, was), below, `${up} px further up, with the question`);
    }
  });
});

test('Code: what is asked about has its beginning before its words and its end after them, and the beginning counts there too', async () => {
  const long = Array.from({ length: 161 }, (_, i) => `echo ${i}`).join('\n');
  for (const approval of [{ ...APPROVAL, command: long, arguments: null }, { ...APPROVAL, command: 'npm test', arguments: null }]) {
    const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval })] });
    // The end stands at 500, everything else at the top, where the head of the page lies over the beginning.
    const seed = (d) => {
      d.w.HTMLElement.prototype.getBoundingClientRect = function () { const y = this.hasAttribute('data-action-end') ? 500 : 0; return { x: 0, y, top: y, bottom: y, left: 0, right: 0, width: 0, height: 0 }; };
      d.w.document.elementFromPoint = (x, y) => (y < 100 ? d.w.document.head : null);
    };
    await openCode(server, { flags: { codeHarness: true }, task: 't1', routes: c.routes, seed }, async (d) => {
      const start = d.q('[data-request-start]'), words = d.q('[data-action-code] [data-line]'), end = d.q('[data-action-end]');
      assert.equal(d.qa('[data-request-start]').length, 1);
      assert.ok(start.compareDocumentPosition(words) & 4 && words.compareDocumentPosition(end) & 4);
      await d.settle(250);
      assert.equal(d.button('Allow once').disabled, true);
      assert.equal(d.q('[data-question-more]').textContent, 'It begins further up');
      assert.equal(d.button('Decline').disabled, false);
      d.w.document.elementFromPoint = () => null; await d.settle(250);
      assert.equal(d.button('Allow once').disabled, false);
      assert.equal(d.q('[data-question-more]'), null);
    });
  }
});
