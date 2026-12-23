'use strict';
// Her computer's live picture (src/v2/data/novie-screen.ts, surfaces/NovieComputer.tsx): what the page says in each state, that it comes back by itself, and that
// it has no way to send a key, a click or the clipboard. A made-up viewer and line; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

/** The viewer and the line, as the page uses them. Every view that was opened is kept. */
function madeUp(d) {
  const views = [];
  class Line extends d.w.EventTarget {
    constructor() { super(); this.sent = []; }
    send(x) { this.sent.push(x); }
    say(n = 1) { for (let i = 0; i < n; i += 1) this.dispatchEvent(new d.w.Event('message')); }
    shut(code) { const e = new d.w.Event('close'); e.code = code; this.dispatchEvent(e); }
  }
  class Viewer {
    constructor(target, line, options) {
      Object.assign(this, { target, line, options, viewOnly: false, gone: false });
      const canvas = d.w.document.createElement('canvas');
      canvas.width = 1280; canvas.height = 800;
      target.append(canvas);
      this.canvas = canvas;
      line.addEventListener('close', () => this.clear()); // as noVNC does
      views.push(this);
    }
    clear() { this.gone = true; this.canvas.remove(); }
    disconnect() { assert.ok(!this.gone, 'cleared twice'); this.clear(); }
  }
  return { views, tools: { load: async () => Viewer, open: () => new Line() } };
}
const until = (d, views, n) => d.waitFor(() => views.length === n, { what: `view ${n}`, timeout: 5000 });

test('the reasons and the waits', async () => {
  const S = await server.ssrLoadModule('/src/v2/data/novie-screen.ts');
  assert.deepEqual([4001, 4002, 4003, 4004, 4005, 1006, 1000].map(S.reasonOf), ['silent', 'refused', 'silent', 'busy', null, 'lost', 'lost']);
  assert.deepEqual([0, 1, 2, 3, 4, 5, 50].map(S.waitBefore), [1000, 2000, 4000, 8000, 15000, 30000, 30000]);
});

test('connecting, live, a tap that only says so, nearer and back', async () => {
  await withDom(server, {}, async (d) => {
    const { NovieComputer } = await d.ssr('/src/v2/surfaces/NovieComputer.tsx');
    const { views, tools } = madeUp(d);
    await d.mount(d.React.createElement(NovieComputer, { tools }));
    const status = () => d.q('[role=status]').textContent;
    assert.equal(status(), 'Connecting to her computer…');
    await until(d, views, 1);
    const [view] = views;
    assert.equal(view.viewOnly, true);
    assert.equal(view.focusOnClick, false);
    assert.equal(view.scaleViewport, true);
    view.line.say(1);
    assert.equal(status(), 'Connecting to her computer…', 'the size alone is no picture');
    await d.act(() => view.line.say(1));
    assert.equal(status(), "Live. You're watching.");
    assert.match(d.q('.her-screen-room').getAttribute('style'), /--screen-w: ?1280; ?--screen-h: ?800/);
    assert.equal(d.q('.her-screen-tip').textContent, '');
    await d.click(d.q('.her-screen-frame'));
    assert.equal(d.q('.her-screen-tip').textContent, "You're only watching");
    const zoom = d.q('.her-screen-zoom');
    assert.equal(zoom.textContent.trim(), 'Zoom in');
    await d.click(zoom);
    assert.ok(d.q('.her-screen-frame').hasAttribute('data-near'));
    assert.equal(d.q('.her-screen-zoom').textContent.trim(), 'Show all');
    assert.deepEqual(view.line.sent, [], 'nothing was sent');
    for (const word of ['Take over', 'Keyboard', 'Paste', 'Restart']) assert.ok(!d.w.document.body.textContent.includes(word), word);
  });
});

test('a computer that does not answer says so, since when, and the page comes back by itself', async () => {
  await withDom(server, {}, async (d) => {
    const { NovieComputer } = await d.ssr('/src/v2/surfaces/NovieComputer.tsx');
    const { views, tools } = madeUp(d);
    await d.mount(d.React.createElement(NovieComputer, { tools }));
    await until(d, views, 1);
    await d.act(() => views[0].line.shut(4001));
    assert.match(d.q('[role=status]').textContent, /^Not reachable since \S+/);
    assert.equal(d.q('.her-screen-off b').textContent, "Her computer isn't answering");
    assert.ok(views[0].gone);
    assert.equal(d.q('.her-screen-zoom'), null);
    await until(d, views, 2);
    assert.match(d.q('[role=status]').textContent, /^Not reachable/, 'no flicker while it tries');
    await d.act(() => views[1].line.say(2));
    assert.equal(d.q('[role=status]').textContent, "Live. You're watching.");
    assert.equal(d.q('.her-screen-off'), null);
    // The hour is over: at once, without calling it a failure.
    await d.act(() => views[1].line.shut(4005));
    await until(d, views, 3);
    assert.equal(d.q('[role=status]').textContent, 'Connecting to her computer…');
    // And a line that says so again and again is not asked in a hurry.
    await d.act(() => views[2].line.shut(4005));
    assert.equal(d.q('.her-screen-off b').textContent, 'The connection was lost');
  });
});

test('leaving the page ends the view, and an older line can no longer speak', async () => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    const heard = [];
    const { stop } = watchScreen(d.w.document.body, (s) => heard.push(s.at), tools);
    await until(d, views, 1);
    stop();
    assert.ok(views[0].gone);
    views[0].line.say(3);
    views[0].line.shut(4001);
    await new Promise((r) => setTimeout(r, 1200));
    assert.deepEqual(heard, ['connecting']);
    assert.equal(views.length, 1);
  });
});

test('a hidden tab watches nothing', async () => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    let seen = 'visible';
    Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => seen });
    const { stop } = watchScreen(d.w.document.body, () => {}, tools);
    await until(d, views, 1);
    seen = 'hidden';
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    assert.ok(views[0].gone);
    seen = 'visible';
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await until(d, views, 2);
    stop();
  });
});

test('the watching line never carries a key or the pointer, and without the switch nothing is offered', async () => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    const watching = watchScreen(d.w.document.body, () => {}, tools);
    await until(d, views, 1);
    const [view] = views;
    const key = Uint8Array.of(4, 1, 0, 0, 0, 0, 0, 65), pointer = Uint8Array.of(5, 1, 0, 9, 0, 9), ready = Uint8Array.of(3, 1, 0, 0, 0, 0, 5, 0, 3, 32);
    for (const m of [key, pointer, ready]) view.line.send(m);
    assert.deepEqual(view.line.sent, [ready], 'dropped while watching');
    const touched = [];
    watching.grip({ touch: (m) => touched.push(m), near: false, fingers: false });
    assert.deepEqual([view.viewOnly, view.focusOnClick, view.scaleViewport, view.clipViewport, view.dragViewport], [false, true, true, false, false]);
    for (const m of [key, pointer, ready]) view.line.send(m);
    assert.deepEqual(touched, [key, pointer]);
    assert.deepEqual(view.line.sent, [ready, ready]);
    watching.grip({ touch: (m) => touched.push(m), near: true, fingers: true });
    assert.deepEqual([view.viewOnly, view.focusOnClick, view.scaleViewport, view.clipViewport, view.dragViewport], [false, false, false, true, true]);
    watching.grip(null);
    assert.equal(view.viewOnly, true);
    view.line.send(key);
    assert.equal(touched.length, 2);
    watching.stop();
  });
});

test('nothing reads or writes a clipboard while watching, and the picture takes no events', () => {
  const read = (f) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', f), 'utf8').replace(/^\s*(\/\/|\/\*|\*).*$/gm, '');
  const code = read('data/novie-screen.ts');
  for (const no of [/clipboard/i, /sendKey/, /onKey/, /onPointer/]) assert.doesNotMatch(code, no);
  const css = read('surfaces/novie-computer.css');
  assert.match(css, /\.her-screen-picture \{[^}]*pointer-events: none/);
  assert.match(css, /\[data-mine\] \.her-screen-picture \{ pointer-events: auto/);
});
