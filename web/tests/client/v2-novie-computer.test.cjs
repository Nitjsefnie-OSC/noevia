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

test('a phone that goes away and comes back keeps the last picture and says that it connects, never a blank "live"', async () => {
  await withDom(server, {}, async (d) => {
    const { NovieComputer } = await d.ssr('/src/v2/surfaces/NovieComputer.tsx');
    const { views, tools } = madeUp(d);
    let seen = 'visible';
    Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => seen });
    const turn = (to) => d.act(() => { seen = to; d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); });
    const stills = () => d.qa('canvas[data-still]').length;
    await d.mount(d.React.createElement(NovieComputer, { tools }));
    assert.match(d.q('.her-screen-off').textContent, /Connecting to her computer/, 'the empty frame says what it waits for');
    await until(d, views, 1);
    await d.act(() => views[0].line.say(2));
    assert.equal(d.q('[role=status]').textContent, "Live. You're watching.");
    for (let round = 1; round <= 3; round += 1) {
      await turn('hidden');
      assert.equal(d.q('[role=status]').textContent, 'Connecting to her computer…', 'nothing is live while nobody looks');
      assert.equal(stills(), 1, 'the last picture stays, and only that one');
      assert.ok(d.q('.her-screen-picture').hasAttribute('data-seen'));
      await turn('visible');
      await until(d, views, round + 1);
      assert.equal(stills(), 1);
      await d.act(() => views[round].line.say(2));
      assert.equal(d.q('[role=status]').textContent, "Live. You're watching.");
      await d.waitFor(() => stills() === 0, { what: 'the old picture is gone once the new one is drawn', timeout: 3000 });
    }
    // A break keeps it too; a computer that lets nobody in shows nothing old.
    await d.act(() => views[3].line.shut(1006));
    assert.equal(stills(), 1);
    assert.equal(d.q('.her-screen-off b').textContent, 'The connection was lost');
    await until(d, views, 5);
    await d.act(() => views[4].line.shut(4002));
    assert.equal(stills(), 0);
    assert.ok(!d.q('.her-screen-picture').hasAttribute('data-seen'));
  });
});

test('a view is live only once something is drawn on it; until then the last picture covers it', async () => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    let light = 0;
    d.w.HTMLCanvasElement.prototype.getContext = () => ({ drawImage() {}, getImageData: () => ({ data: new Uint8ClampedArray(640).fill(light) }) });
    const box = d.w.document.createElement('div');
    const stills = () => box.querySelectorAll('canvas[data-still]').length;
    const told = [];
    const { stop } = watchScreen(box, (s) => told.push(s.at), tools);
    await until(d, views, 1);
    views[0].line.say(2);
    views[0].line.shut(1006);
    assert.equal(stills(), 0, 'a view that never drew anything leaves no black frame behind');
    await until(d, views, 2);
    light = 200;
    views[1].line.say(2);
    assert.equal(told.at(-1), 'live');
    views[1].line.shut(1006);
    assert.equal(stills(), 1);
    await until(d, views, 3);
    light = 0;
    views[2].line.say(2);
    await new Promise((r) => setTimeout(r, 900));
    assert.equal(stills(), 1, 'the new view is still black');
    assert.notEqual(told.at(-1), 'live', 'and a black view is not called live');
    views[2].line.shut(1006);
    assert.equal(stills(), 1, 'a view that never drew anything leaves the older picture');
    await until(d, views, 4);
    views[3].line.say(2);
    light = 200;
    await d.waitFor(() => stills() === 0, { what: 'the old picture gives way', timeout: 3000 });
    assert.equal(told.at(-1), 'live');
    stop();
    assert.equal(box.children.length, 0);
  });
});

test('a page woken without a word starts again when its line is dead, and a line that never answers is given up', async (tc) => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    const told = [];
    const clock = Date.now;
    let later = 0;
    Date.now = () => clock() + later;
    const slow = d.w.setTimeout;
    const waits = [];
    // What is left of the 12 seconds: a millisecond may have gone by since they began.
    d.w.setTimeout = global.window.setTimeout = (f, ms, ...a) => { if (ms > 11_000 && ms <= 12_000) waits.push(f); return slow.call(d.w, f, ms, ...a); };
    tc.after(() => { Date.now = clock; });
    const box = d.w.document.createElement('div');
    const { stop } = watchScreen(box, (s) => told.push(s.at), tools);
    try {
      await until(d, views, 1);
      assert.ok(waits.length, 'the first answer is waited for 12 seconds, not 35');
      waits.at(-1)();
      assert.equal(told.at(-1), 'off', 'then it says so and tries again');
      await until(d, views, 2);
      views[1].line.say(2);
      assert.equal(told.at(-1), 'live');
      d.w.dispatchEvent(new d.w.Event('focus'));
      await new Promise((r) => setTimeout(r, 50));
      assert.equal(views.length, 2, 'a line that spoke just now is left alone');
      later = 40_000;
      d.w.dispatchEvent(new d.w.Event('pageshow'));
      await until(d, views, 3);
      assert.equal(told.at(-1), 'connecting');
    } finally { stop(); Date.now = clock; d.w.setTimeout = slow; }
    assert.equal(box.querySelectorAll('canvas').length, 0, 'nothing of it stays when the page is left');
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

test('while he has her computer a look elsewhere keeps the view, and after a break the last picture stays', async () => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    let seen = 'visible';
    Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => seen });
    const turn = (to) => { seen = to; d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); };
    const box = d.w.document.createElement('div');
    const told = [];
    const watching = watchScreen(box, (s) => told.push(s.at), tools);
    await until(d, views, 1);
    views[0].line.say(2);
    watching.grip({ touch() {}, near: false, fingers: true });
    turn('hidden');
    turn('visible');
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(views.length, 1, 'the same view goes on');
    assert.equal(told.at(-1), 'live');
    views[0].line.shut(1006);
    assert.equal(box.querySelectorAll('canvas[data-still]').length, 1);
    await until(d, views, 2);
    assert.equal(views[1].viewOnly, false, 'the next view is his too');
    views[1].line.say(2);
    assert.equal(told.at(-1), 'live');
    watching.grip(null);
    turn('hidden');
    assert.ok(views[1].gone, 'watching again: a hidden page watches nothing');
    watching.stop();
    assert.equal(box.children.length, 0);
  });
});

test('a phone that slept shows no picture older than a minute, however it wakes', async () => {
  for (const [name, asleep, wake, grip] of [['hidden, then shown', 'hidden', 'visible', false], ['woken without a word', null, 'pageshow', false], ['while he has it', 'hidden', 'visible', true]]) {
    for (const [hours, left] of [[3, 0], [40 / 3600, 1]]) {
      await withDom(server, {}, async (d) => {
        const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
        const { views, tools } = madeUp(d);
        let seen = 'visible', later = 0;
        const clock = Date.now;
        Date.now = () => clock() + later;
        Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => seen });
        const turn = (to) => { if (to === 'pageshow') { d.w.dispatchEvent(new d.w.Event(to)); return; } seen = to; d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); };
        const box = d.w.document.createElement('div');
        const told = [];
        const watching = watchScreen(box, (s) => told.push(s), tools);
        try {
          await until(d, views, 1);
          views[0].line.say(2);
          if (grip) watching.grip({ touch() {}, near: false, fingers: true });
          if (asleep) turn(asleep);
          later = hours * 3600_000;
          turn(wake);
          assert.equal(box.querySelectorAll('canvas[data-still]').length, left, `${name}, ${hours} hours`);
          assert.deepEqual([told.at(-1).at, !!told.at(-1).still], ['connecting', !!left], `${name}, ${hours} hours`);
        } finally { watching.stop(); Date.now = clock; }
      });
    }
  }
});

test('after "refused" neither switching apps nor the network makes it ask sooner, and a working view is left alone', async () => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    let seen = 'visible';
    Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => seen });
    const turn = (to) => { seen = to; d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); };
    const told = [];
    const { stop } = watchScreen(d.w.document.createElement('div'), (s) => told.push(s), tools);
    await until(d, views, 1);
    views[0].line.shut(4002);
    await until(d, views, 2);
    views[1].line.shut(4002); // now two seconds, then four
    const from = Date.now();
    for (let i = 0; i < 6; i += 1) { turn('hidden'); turn('visible'); d.w.dispatchEvent(new d.w.Event('online')); await new Promise((r) => setTimeout(r, 200)); }
    assert.equal(views.length, 2, 'not asked again before its time');
    assert.equal(told.at(-1).why, 'refused', 'and the page still says why');
    await until(d, views, 3);
    assert.ok(Date.now() - from >= 1900);
    views[2].line.say(2);
    assert.equal(told.at(-1).at, 'live');
    d.w.dispatchEvent(new d.w.Event('online'));
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(views.length, 3, 'the network coming back does not end a view that works');
    turn('hidden');
    turn('visible');
    await until(d, views, 4);
    assert.equal(told.at(-1).at, 'connecting', 'let in once, it starts at once again');
    stop();
  });
});

test('a line that falls silent is believed for 35 seconds while watching, and for 22 while he has her computer', async () => {
  await withDom(server, {}, async (d) => {
    const { watchScreen } = await d.ssr('/src/v2/data/novie-screen.ts');
    const { views, tools } = madeUp(d);
    const slow = d.w.setTimeout;
    const waits = [];
    d.w.setTimeout = global.window.setTimeout = (f, ms, ...a) => { if (ms > 13_000 && ms < 40_000) waits.push({ f, ms }); return slow.call(d.w, f, ms, ...a); };
    const told = [];
    const watching = watchScreen(d.w.document.createElement('div'), (s) => told.push(s.at), tools);
    const about = (n) => assert.ok(Math.abs(waits.at(-1).ms - n) < 1000, `${waits.at(-1).ms} is about ${n}`);
    try {
      await until(d, views, 1);
      views[0].line.say(2);
      about(35_000);
      watching.grip({ touch() {}, near: false, fingers: true });
      about(22_000);
      views[0].line.say(1);
      about(22_000);
      waits.at(-1).f();
      assert.equal(told.at(-1), 'off', 'then it is no longer live, and nothing he types goes out');
      watching.grip(null);
    } finally { watching.stop(); d.w.setTimeout = slow; }
  });
});

test('nothing reads or writes a clipboard while watching, and the picture takes no events', () => {
  const read = (f) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', f), 'utf8').replace(/^\s*(\/\/|\/\*|\*).*$/gm, '');
  const code = read('data/novie-screen.ts');
  for (const no of [/clipboard/i, /sendKey/, /onKey/, /onPointer/]) assert.doesNotMatch(code, no);
  const css = read('surfaces/novie-computer.css');
  assert.match(css, /\.her-screen-picture \{[^}]*pointer-events: none/);
  assert.match(css, /\[data-mine\] \.her-screen-picture \{ pointer-events: auto/);
  for (const [rule] of css.matchAll(/^\.her-screen-(?:frame|scroll|picture)\b[^{]*\{[^}]*\}/gm)) assert.doesNotMatch(rule, /border-radius/, 'her picture has square corners: her panel and her clock sit in them');
});
