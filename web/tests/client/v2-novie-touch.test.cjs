'use strict';
// Fingers on Novie's computer (src/v2/data/novie-touch.ts, surfaces/use-her-fingers.ts, NovieComputer.tsx): what each of them sends, and above all when nothing
// may go out and what is held is let go. A made-up line, viewer and passkey; the room is 360 by 500, her screen 1280 by 800.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const OFFER = { offer: { challenge: 'Y2hhbGxlbmdl', rpId: 'app.example.test', passkeys: ['AAAA'] } };
const handler = async (rel) => (rel === '/api/features' ? { flags: { workspaceNovieComputer: true, workspaceNovieHand: true } } : undefined);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const HOLD = 520;
const S = 360 / 1280, TOP = (500 - 800 * S) / 2;
/** A place on her screen, as the finger finds it while all of it is seen. */
const at = (x, y, id = 1) => ({ identifier: id, clientX: (x + 0.5) * S, clientY: TOP + (y + 0.5) * S });
const go = (f, dx, dy) => ({ ...f, clientX: f.clientX + dx, clientY: f.clientY + dy });

async function page(d, mine = true) {
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  d.w.matchMedia = (q) => ({ matches: /coarse/.test(q), media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} });
  const room = { clientWidth: 360, clientHeight: 500 }, looks = new Set();
  for (const k of ['clientWidth', 'clientHeight']) Object.defineProperty(d.w.HTMLElement.prototype, k, { configurable: true, get() { return this.classList.contains('her-screen-room') ? room[k] : 0; } });
  globalThis.ResizeObserver = class { constructor(f) { this.f = f; } observe() { looks.add(this.f); } disconnect() { looks.delete(this.f); } };
  const lines = [], views = [];
  class Line extends d.w.EventTarget {
    constructor() { super(); this.sent = []; this.readyState = 1; lines.push(this); }
    send(x) { this.sent.push([...x]); }
    say(o) { const e = new d.w.Event('message'); e.data = JSON.stringify(o); this.dispatchEvent(e); }
    close() { this.readyState = 3; }
  }
  class Viewer {
    constructor(target, line) { const c = d.w.document.createElement('canvas'); c.width = 1280; c.height = 800; target.append(c); Object.assign(this, { line, canvas: c }); views.push(this); for (const t of ['touchstart', 'touchmove', 'touchend']) c.addEventListener(t, () => { this.touched = true; }); }
    focus() {}
    disconnect() { this.canvas.remove(); }
  }
  class Picture extends d.w.EventTarget { send() {} }
  const { NovieComputer } = await d.ssr('/src/v2/surfaces/NovieComputer.tsx');
  await d.mount(d.React.createElement(NovieComputer, { tools: { load: async () => Viewer, open: () => new Picture() }, handTools: { open: () => new Line(), passkey: async () => ({ id: 'AAAA' }), diaryLocked: async () => false } }));
  await d.waitFor(() => views.length === 1, { what: 'the view' });
  const show = (n) => d.act(() => { for (let i = 0; i < 2; i += 1) views[n].line.dispatchEvent(new d.w.Event('message')); });
  await show(0);
  await d.waitFor(() => d.q('.her-screen-go'), { what: 'the button' });
  const p = {
    lines, views, show,
    go: () => d.q('.her-screen-go'),
    async take() { await d.click(p.go()); await d.act(async () => { lines[0].say(OFFER); await wait(20); }); await d.act(() => lines[0].say({ yours: 300 })); p.heard(); },
    /** One touch event, with the fingers that are down after it. */
    finger: (type, ...down) => d.act(() => { const e = new d.w.Event(type, { bubbles: true, cancelable: true }); e.touches = down.map((f) => ({ ...f, target: views.at(-1).canvas })); (views.at(-1).canvas.isConnected ? views.at(-1).canvas : d.q('.her-screen-room')).dispatchEvent(e); p.last = e; }),
    /** What went out as pointer messages since the last time: [buttons, x, y]. */
    heard: () => (lines[0]?.sent.splice(0) ?? []).filter((m) => m[0] === 2).map((m) => [m[7], m[3] * 256 + m[4], m[5] * 256 + m[6]]),
    /** The room around the picture gets another size (or is only looked at again). */
    room: (w, h) => d.act(() => { room.clientWidth = w; room.clientHeight = h; for (const f of [...looks]) f(); }),
    scale: () => parseFloat(d.q('.her-screen-picture').style.width) / 1280,
    turn: (to) => d.act(() => { Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => to }); d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }),
  };
  if (mine) await p.take();
  return p;
}
const withPage = async (f, mine) => { try { await withDom(server, { handler }, async (d) => f(await page(d, mine), d)); } finally { delete globalThis.ResizeObserver; } };
const drag = async (p, d) => { const f = at(300, 300); await p.finger('touchstart', f); await d.act(() => wait(HOLD)); await p.finger('touchmove', go(f, 30, 0)); return go(f, 30, 0); };

test('a tap clicks exactly there, once the finger is up; a second one lands on the first', () => withPage(async (p, d) => {
  await p.finger('touchstart', at(640, 400));
  assert.deepEqual(p.heard(), [], 'nothing before it is clear what it is');
  await p.finger('touchend');
  assert.deepEqual(p.heard(), [[0, 640, 400], [1, 640, 400], [0, 640, 400]]);
  assert.ok(d.q('.her-screen-mark[data-what="click"]'), 'it shows where');
  await p.finger('touchstart', at(660, 410));
  await p.finger('touchend');
  assert.deepEqual(p.heard(), [[0, 640, 400], [1, 640, 400], [0, 640, 400]], 'a double click has one place');
  assert.ok(p.last.defaultPrevented && !p.views[0].touched, 'noVNC and the phone see none of it');
  await p.finger('touchstart', { identifier: 1, clientX: 100, clientY: 20 });
  await p.finger('touchend');
  assert.deepEqual(p.heard(), [], 'beside the picture is not on it');
}));

test('one finger scrolls and never presses a button', () => withPage(async (p) => {
  const f = at(640, 400);
  for (const [dx, dy, button] of [[0, -60, 16], [0, 60, 8], [-60, 0, 64], [60, 0, 32]]) {
    await p.finger('touchstart', f);
    await p.finger('touchmove', go(f, dx / 2, dy / 2));
    await p.finger('touchmove', go(f, dx, dy));
    await p.finger('touchend');
    const sent = p.heard();
    assert.ok(sent.filter(([b]) => b === button).length >= 3, `${dx},${dy}: ${JSON.stringify(sent)}`);
    assert.ok(sent.every(([b, x, y]) => (b === 0 || b === button) && x === 640 && y === 400), `${dx},${dy}`);
    assert.equal(sent.at(-1)[0], 0);
  }
}));

test('holding is the right button; holding and moving drags', () => withPage(async (p, d) => {
  await p.finger('touchstart', at(300, 300));
  await d.act(() => wait(HOLD));
  assert.deepEqual(p.heard(), []);
  assert.ok(d.q('.her-screen-mark[data-what="held"]'));
  await p.finger('touchend');
  assert.deepEqual(p.heard(), [[0, 300, 300], [4, 300, 300], [0, 300, 300]]);
  const f = await drag(p, d);
  await p.finger('touchmove', go(f, 30, 0));
  await p.finger('touchend');
  const sent = p.heard();
  assert.deepEqual(sent.slice(0, 2), [[0, 300, 300], [1, 300, 300]], 'from where it was held');
  assert.ok(sent.slice(1, -1).every(([b]) => b === 1) && sent.at(-1)[0] === 0 && sent.at(-1)[1] > 500, JSON.stringify(sent));
}));

test('a pinch sends nothing, however it begins, and a tap afterwards lands where it is put', () => withPage(async (p, d) => {
  const [a, b] = [at(600, 400, 1), at(680, 400, 2)];
  await p.finger('touchstart', a);
  await p.finger('touchmove', go(a, 4, 0));
  await p.finger('touchstart', a, b);
  await p.finger('touchmove', go(a, -60, 0), go(b, 60, 0));
  await p.finger('touchend', go(b, 60, 0));
  await p.finger('touchmove', go(b, 0, 40));
  await p.finger('touchend');
  await d.act(() => wait(HOLD));
  assert.deepEqual(p.heard(), []);
  assert.ok(p.scale() > 4 * S, `larger: ${p.scale()}`);
  assert.equal(parseFloat(d.q('.her-screen-frame').style.height), 500, 'it grows into the room');
  const pic = d.q('.her-screen-picture').style, frame = d.q('.her-screen-frame').style;
  await p.finger('touchstart', { identifier: 3, clientX: 90, clientY: 120 });
  await p.finger('touchend');
  const want = [(90 - parseFloat(pic.left) - parseFloat(frame.left)) / p.scale(), (120 - parseFloat(pic.top) - parseFloat(frame.top)) / p.scale()].map(Math.floor);
  assert.deepEqual(p.heard()[1], [1, ...want]);
}));

test('a second finger ends a hold without a click, and a drag by letting go', () => withPage(async (p, d) => {
  const f = at(300, 300);
  await p.finger('touchstart', f);
  await d.act(() => wait(HOLD));
  await p.finger('touchstart', f, at(700, 300, 2));
  await p.finger('touchend');
  assert.deepEqual(p.heard(), [], 'no right click');
  const g = await drag(p, d);
  assert.equal(p.heard().at(-1)[0], 1);
  await p.finger('touchstart', g, at(700, 300, 2));
  assert.deepEqual(p.heard().map(([b]) => b), [0], 'let go at once');
  await p.finger('touchmove', go(g, 40, 0), at(700, 300, 2));
  await p.finger('touchend', go(g, 40, 0));
  await p.finger('touchmove', go(g, 60, 0));
  await p.finger('touchend');
  assert.deepEqual(p.heard(), []);
}));

test('whatever is held is let go when the view breaks, the app goes to the back, the phone takes the finger away, or he gives it back', async () => {
  const ends = {
    'the view breaks': (p, d) => d.act(() => { const e = new d.w.Event('close'); e.code = 1006; p.views[0].line.dispatchEvent(e); }),
    'the app goes to the back': (p) => p.turn('hidden'),
    'another window': (p, d) => d.act(() => { d.w.dispatchEvent(new d.w.Event('blur')); }),
    'the page is left': (p, d) => d.act(() => { d.w.dispatchEvent(new d.w.Event('pagehide')); }),
    'the phone takes it': (p) => p.finger('touchcancel'),
    'he gives it back': (p, d) => d.click(p.go()),
  };
  for (const [name, end] of Object.entries(ends)) await withPage(async (p, d) => {
    const f = await drag(p, d);
    assert.equal(p.heard().at(-1)[0], 1, name);
    await end(p, d);
    const sent = p.lines[0].sent.splice(0);
    assert.deepEqual(sent.filter((m) => m[0] === 2).map((m) => m[7]), [0], `${name}: let go, once`);
    if (name === 'he gives it back') assert.deepEqual(sent.map((m) => m[0]), [2, 6], 'first let go, then give back');
    await p.finger('touchmove', go(f, 40, 0));
    await p.finger('touchend');
    if (name === 'he gives it back') { await p.finger('touchstart', at(100, 100)); await p.finger('touchend'); }
    assert.deepEqual(p.heard(), [], `${name}: and nothing after it`);
  });
});

const CHANGES = { 'the hint line goes': [360, 524], 'the keyboard comes': [360, 260], 'the phone is turned': [640, 300] };
test('the room changes while a finger is down: no click, not somewhere else either', async () => {
  for (const [name, to] of Object.entries(CHANGES)) for (const held of [false, true]) await withPage(async (p, d) => {
    const f = at(836, 498);
    await p.finger('touchstart', f);
    if (held) await d.act(() => wait(HOLD));
    await p.room(...to);
    await p.finger('touchmove', go(f, 2, 2));
    await p.finger('touchend');
    assert.deepEqual(p.heard(), [], `${name}, held: ${held}`);
    assert.equal(d.q('.her-screen-mark'), null, name);
    const s = Math.min(to[0] / 1280, to[1] / 800);
    await p.finger('touchstart', { identifier: 2, clientX: (to[0] - 1280 * s) / 2 + 836.5 * s, clientY: (to[1] - 800 * s) / 2 + 498.5 * s });
    await p.finger('touchend');
    assert.deepEqual(p.heard()[1], [1, 836, 498], `${name}: the next tap lands`);
  });
});

test('the room changes during a drag: it is let go where it was', async () => {
  for (const [name, to] of Object.entries(CHANGES)) await withPage(async (p, d) => {
    const f = await drag(p, d);
    const [button, x, y] = p.heard().at(-1);
    assert.equal(button, 1);
    await p.room(...to);
    assert.deepEqual(p.heard(), [[0, x, y]], name);
    await p.finger('touchmove', go(f, 40, 0));
    await p.finger('touchend');
    assert.deepEqual(p.heard(), [], `${name}: and nothing after it`);
  });
});

test('zooming does not count as another room: a pinch goes on to its end', () => withPage(async (p) => {
  const [a, b] = [at(600, 400, 1), at(680, 400, 2)];
  await p.finger('touchstart', a, b);
  let last = p.scale();
  for (const by of [15, 30, 45, 60]) {
    await p.finger('touchmove', go(a, -by, 0), go(b, by, 0));
    await p.room(360, 500);
    assert.ok(p.scale() > last * 1.1, `at ${by}: ${last} to ${p.scale()}`);
    last = p.scale();
  }
  await p.finger('touchend');
  assert.deepEqual(p.heard(), []);
}));

test('an old picture takes no touch, and a finger from before it broke or before he had it does nothing later', async () => {
  await withPage(async (p, d) => {
    const f = at(300, 300);
    await p.finger('touchstart', f);
    await d.act(() => { const e = new d.w.Event('close'); e.code = 4005; p.views[0].line.dispatchEvent(e); });
    await d.waitFor(() => p.views.length === 2, { what: 'the next view' });
    assert.equal(d.q('[data-novie-computer]').dataset.novieComputer, 'connecting');
    await p.finger('touchstart', f); await p.finger('touchend');
    await p.finger('touchstart', f); await p.finger('touchmove', go(f, 0, 60)); await p.finger('touchend');
    await p.finger('touchstart', f); await d.act(() => wait(HOLD)); await p.finger('touchend');
    assert.deepEqual(p.heard(), [], 'connecting');
    await p.finger('touchstart', f);
    await p.show(1);
    await p.finger('touchend');
    assert.deepEqual(p.heard(), [], 'put down on the old picture, lifted on the new one');
    await p.finger('touchstart', f); await p.finger('touchend');
    assert.equal(p.heard().length, 3, 'live again');
  });
  await withPage(async (p, d) => {
    const f = await drag(p, d);
    await d.act(() => { const e = new d.w.Event('close'); e.code = 4005; p.views[0].line.dispatchEvent(e); });
    await d.waitFor(() => p.views.length === 2, { what: 'the next view' });
    await p.show(1);
    p.heard();
    await p.finger('touchmove', go(f, 40, 0));
    await p.finger('touchend');
    assert.deepEqual(p.heard(), [], 'a drag does not go on in the next view');
  });
  await withPage(async (p) => {
    await p.finger('touchstart', at(300, 300));
    await p.take();
    await p.finger('touchend');
    assert.deepEqual(p.heard(), [], 'put down while watching');
  }, false);
});

test('watching: pinch and move look closer, a tap says so, nothing is sent', () => withPage(async (p, d) => {
  const sent = [];
  p.views[0].line.send = (m) => sent.push(m);
  const [a, b] = [at(600, 400, 1), at(680, 400, 2)];
  await p.finger('touchstart', a, b);
  await p.finger('touchmove', go(a, -60, 0), go(b, 60, 0));
  await p.finger('touchend');
  assert.ok(p.scale() > 2 * S);
  const left = parseFloat(d.q('.her-screen-picture').style.left);
  await p.finger('touchstart', a);
  await p.finger('touchmove', go(a, 40, 0));
  await p.finger('touchend');
  assert.equal(Math.round(parseFloat(d.q('.her-screen-picture').style.left) - left), 40);
  await p.finger('touchstart', a);
  await p.finger('touchend');
  assert.match(d.q('.her-screen-tip').textContent, /only watching/);
  assert.equal(p.lines.length + sent.length, 0);
}, false));

test('the whole phone: the way out, "Give back" and the warning are there, and the hint is said once', () => withPage(async (p, d) => {
  assert.match(d.q('.her-screen-note').textContent, /Pinch to zoom/);
  const full = () => d.qa('button').find((x) => /ull window/.test(x.textContent));
  await d.click(full());
  assert.equal(d.q('.her-screen').dataset.full, '');
  assert.match(full().textContent, /Leave full window/);
  await d.act(() => p.lines[0].say({ soon: 30 }));
  assert.match(d.q('.her-screen-long').textContent, /Goes back to Novie in 30 s/);
  assert.match(d.q('.her-screen-short').textContent, /30 s/);
  await d.click(p.go());
  await d.act(() => p.lines[0].say({ over: 'gave-back' }));
  assert.equal(d.q('.her-screen').dataset.hasIt, 'novie');
  await d.act(() => { d.q('.her-screen').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
  assert.equal(d.q('.her-screen').dataset.full, undefined);
  await d.click(p.go());
  await d.act(async () => { p.lines[1].say(OFFER); await wait(20); });
  await d.act(() => p.lines[1].say({ yours: 300 }));
  assert.equal(d.q('.her-screen-note').textContent, '', 'not a second time');
}));

test('turned, or with the keyboard: what he looks at stays, and the place he types at is in sight', async () => {
  const T = await server.ssrLoadModule('/src/v2/data/novie-touch.ts');
  const up = { width: 360, height: 500, screenW: 1280, screenH: 800 }, side = { ...up, width: 640, height: 300 }, keys = { ...up, height: 180 };
  const all = T.refit({ scale: 0, x: 0, y: 0 }, up, up, false, null);
  assert.equal(all.scale, T.whole(up));
  assert.equal(T.refit(all, up, side, false, null).scale, T.whole(side), 'all of it stays all of it');
  const near = T.within({ scale: 1, x: -500, y: -200 }, up);
  const middle = (v, r) => T.onHers({ x: r.width / 2, y: r.height / 2 }, v, r);
  assert.deepEqual(middle(T.refit(near, up, side, false, null), side), middle(near, up), 'the same middle');
  for (const [v, spot] of [[near, { x: 700, y: 650 }], [near, { x: 520, y: 210 }], [all, { x: 900, y: 780 }]]) {
    const typed = T.refit(v, up, keys, true, spot);
    assert.equal(typed.scale, v.scale, 'the picture keeps its size');
    const [x, y] = [typed.x + spot.x * typed.scale, typed.y + spot.y * typed.scale];
    assert.ok(x > 0 && x < 360 && y > 0 && y < 180, JSON.stringify({ x, y, spot }));
  }
  assert.equal(T.refit(T.refit(all, up, keys, true, null), keys, up, false, null).scale, all.scale, 'and back');
});
