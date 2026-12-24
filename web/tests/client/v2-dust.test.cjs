'use strict';
// The dust behind the page (src/v2/dust): it gets numbers and never a word, it stops completely once it has settled, it keeps out of the way of text, touch and
// screen readers. A counted pen and hand-cranked frames; how it looks and what it costs is in web/qa/v2-dust.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const DIR = path.join(__dirname, '..', '..', 'src', 'v2', 'dust');
const code = (f) => fs.readFileSync(path.join(DIR, f), 'utf8').replace(/^\s*(\/\/|\/\*|\*).*$/gm, '').replace(/\/\*[^]*?\*\//g, '');
const PAGE = { width: 393, height: 760, top: 56, foot: 620, floor: 740, words: [[16, 80, 377, 300]] };
const night = ['#000000', '#f0efec', '#8f8b84', '#d97a8b'], day = ['#faf9f5', '#23201a', '#6c686b', '#8a2a3b'];

/** The engine with a pen that keeps what it drew, and frames that come when the test says so. */
async function engine(d) {
  const { createDust } = await d.ssr('/src/v2/dust/dust-engine.ts');
  const { dustColors } = await d.ssr('/src/v2/dust/dust-colors.ts');
  const seen = { pictures: 0, dots: [], on: null, asked: null, clock: 1000 };
  const pen = { fillStyle: '', setTransform() {}, clearRect() { seen.pictures += 1; seen.dots = []; }, fillRect(x, y, w) { seen.dots.push({ x, y, w, paint: this.fillStyle }); } };
  const canvas = { width: 0, height: 0, getContext: () => pen };
  d.w.requestAnimationFrame = (f) => { assert.equal(seen.asked, null, 'one frame at a time'); seen.asked = f; return 7; };
  d.w.cancelAnimationFrame = () => { seen.asked = null; };
  let state = 'visible';
  Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => state });
  const dust = createDust(canvas, (on) => { seen.on = on; });
  const colors = dustColors(...night);
  const input = { here: true, messages: 0, waiting: 0, page: PAGE, colors, still: false };
  return {
    seen, dust, colors, dustColors,
    set: (next) => { Object.assign(input, next); dust.set({ ...input }); },
    /** Lets the screen offer frames for so long; returns how many pictures were drawn. */
    run: (ms, hz = 60) => { const from = seen.pictures; for (const end = seen.clock + ms; seen.clock < end;) { seen.clock += 1000 / hz; const f = seen.asked; seen.asked = null; f?.(seen.clock); } return seen.pictures - from; },
    turn: (to) => { state = to; d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); },
    /** Middle of the bright dots: the planet. */
    planet: () => { const b = seen.dots.filter((x) => x.w <= 1 && x.w >= 0.5); return b.reduce((s, x) => s + x.y, 0) / b.length; },
  };
}
const level = (colors, paint) => Math.floor(colors.paint.indexOf(paint) / 3);

test('at rest nothing runs: one picture, then no frame at all, until something changes', () => withDom(server, {}, async (d) => {
  const e = await engine(d);
  e.set({ messages: 2 });
  assert.equal(e.run(60_000), 1, 'opened on a chat: it stands there at once');
  assert.equal(e.seen.asked, null);
  const low = e.planet();
  e.set({ messages: 3 });
  const drawn = e.run(12_000);
  assert.ok(drawn > 30 && drawn < 270, `a message moves it for a few seconds: ${drawn}`);
  assert.ok(e.planet() < low - 10, 'and it has risen');
  assert.equal(e.seen.asked, null, 'then it stops');
  assert.equal(e.run(60_000), 0);
}));

test('never more than 30 pictures a second, on a fast screen either', () => withDom(server, {}, async (d) => {
  for (const hz of [60, 90, 120]) {
    const e = await engine(d);
    e.set({}); e.run(200, hz);
    e.set({ messages: 5 });
    const n = e.run(1000, hz);
    assert.ok(n > 15 && n <= 31, `${hz} Hz: ${n}`);
    e.dust.stop();
  }
}));

test('still: one picture for every change, and no frame between', () => withDom(server, {}, async (d) => {
  const e = await engine(d);
  e.set({ still: true });
  assert.equal(e.run(1000), 1);
  const low = e.planet();
  e.set({ messages: 4 });
  assert.equal(e.run(5000), 1);
  assert.ok(e.planet() < low - 50, 'it is where it would have gone');
  e.set({ waiting: 1 });
  assert.equal(e.run(5000), 1);
}));

test('out of sight nothing runs, and back again it is one picture', () => withDom(server, {}, async (d) => {
  const e = await engine(d);
  e.set({}); e.run(200);
  e.set({ messages: 6 }); e.run(300);
  assert.ok(e.seen.asked, 'on its way');
  e.turn('hidden');
  assert.equal(e.seen.asked, null);
  e.set({ messages: 7 });
  assert.equal(e.run(10_000), 0);
  e.turn('visible');
  assert.equal(e.run(10_000), 1);
}));

test('it goes and comes with the page: gone, the canvas is empty and hidden, and nothing runs', () => withDom(server, {}, async (d) => {
  const e = await engine(d);
  e.set({ messages: 4 }); e.run(500);
  assert.equal(e.seen.on, true);
  e.set({ here: false });
  const n = e.run(5000);
  assert.ok(n > 5 && n < 40, `quickly: ${n}`);
  assert.deepEqual([e.seen.on, e.seen.dots.length, e.seen.asked], [false, 0, null]);
  e.set({ messages: 9 });
  assert.equal(e.run(5000), 0, 'what happens elsewhere draws nothing');
  e.set({ here: true });
  const back = e.run(5000);
  assert.ok(back > 60 && back < 100, `it gathers in three seconds: ${back}`);
  assert.equal(e.seen.on, true);
}));

test('it steps back to a fifth while something waits for him', () => withDom(server, {}, async (d) => {
  const e = await engine(d);
  const bright = () => Math.max(...e.seen.dots.map((x) => level(e.colors, x.paint)));
  e.set({ messages: 4, page: { ...PAGE, words: [] } }); e.run(500);
  const before = bright();
  e.set({ waiting: 1 }); e.run(3000);
  assert.ok(bright() <= before / 5 + 1 && bright() > 0, `${before} to ${bright()}`);
  e.set({ waiting: 0 }); e.run(3000);
  assert.equal(bright(), before);
}));

test('where words stand every grain stays below the step at which text can still be read, moving or not', () => withDom(server, {}, async (d) => {
  const { contrast } = await d.ssr('/src/v2/shell/theme.ts');
  for (const set of [night, day]) {
    const e = await engine(d);
    const colors = e.dustColors(...set);
    const quiet = set[2];
    assert.ok(colors.underWords >= 1, 'something may still be seen');
    const check = (what) => { for (const x of e.seen.dots) if (x.y < 700) assert.ok(contrast(quiet, x.paint) >= 4.5, `${what}: ${x.paint} at ${x.y}`); };
    e.set({ colors, messages: 40, page: { ...PAGE, words: [[0, 0, 393, 700]] } }); e.run(200);
    assert.ok(e.seen.dots.length > 500);
    check('a long chat');
    e.set({ here: false });
    for (let i = 0; i < 6; i += 1) { e.run(100); check('leaving'); }
    e.set({ here: true });
    for (let i = 0; i < 20; i += 1) { e.run(150); check('coming'); }
    e.dust.stop();
  }
  const e = await engine(d);
  // One short line across the planet: dim on it, bright beside it.
  const line = [150, 440, 210, 460];
  e.set({ messages: 40, page: { ...PAGE, words: [line] } }); e.run(200);
  const on = e.seen.dots.filter((x) => x.x > line[0] - 3 && x.x < line[2] + 3 && x.y > line[1] - 3 && x.y < line[3] + 3), off = e.seen.dots.filter((x) => x.y > 495);
  assert.ok(on.length > 20 && on.every((x) => level(e.colors, x.paint) <= e.colors.underWords), 'on the line');
  assert.ok(off.some((x) => level(e.colors, x.paint) > e.colors.underWords * 3), 'beside it');
  assert.equal(e.dustColors('#000000', '#ffffff', '#707070', '#d97a8b').underWords, 0, 'text that has nothing to spare gets no dust behind it');
  assert.equal(e.dustColors('', '#ffffff', '#777777', '#d97a8b'), null);
}));

test('the moon stands beside the planet, never before it, however far the talk has gone', async () => {
  const { grains, sky, riseOf, chatPlace } = await server.ssrLoadModule('/src/v2/dust/dust-world.ts');
  const out = new Float32Array(3), MOON = 1;
  for (const width of [320, 393, 820, 1160]) for (let n = 0; n < 60; n += 1) for (const day of [false, true]) {
    const g = grains(day), s = sky({ ...PAGE, width }, riseOf(n));
    let near = Infinity;
    for (let i = 0; i < g.n; i += 1) if (g.kind[i] === MOON) { chatPlace(g, i, s, out); near = Math.min(near, Math.hypot(out[0] - s.x, out[1] - s.y)); }
    assert.ok(near > s.r, `${width} wide, ${n} messages: ${near} inside ${s.r}`);
  }
});

test('it is told numbers only: anything else becomes 0', async () => {
  const { tellDust, dustFacts } = await server.ssrLoadModule('/src/v2/dust/dust-facts.ts');
  tellDust({ messages: 3, waiting: 1 });
  assert.deepEqual(dustFacts(), { messages: 3, waiting: 1 });
  tellDust({ messages: 'Is there life on a balcony?', waiting: { text: 'x' }, title: 'Balcony' });
  assert.deepEqual(dustFacts(), { messages: 0, waiting: 0 });
  tellDust({ messages: NaN, waiting: 7.9 });
  assert.deepEqual(dustFacts(), { messages: 0, waiting: 1 });
});

test('no way from the drawing to what is said: no words read, no chat, no request, no storage', () => {
  const files = fs.readdirSync(DIR).filter((f) => /\.tsx?$/.test(f));
  assert.deepEqual(files.sort(), ['DustLayer.tsx', 'dust-colors.ts', 'dust-engine.ts', 'dust-facts.ts', 'dust-world.ts']);
  for (const f of files) {
    const src = code(f);
    for (const no of [/textContent|innerText|innerHTML|outerHTML|nodeValue|\.value\b|\.title\b|getSelection|TreeWalker/, /fetch\(|WebSocket|XMLHttp|safeLocal|safeSession|localStorage|toDataURL|toBlob|getImageData/, /setInterval|setTimeout/]) assert.doesNotMatch(src, no, f);
    for (const [, from] of src.matchAll(/from '([^']+)'/g)) assert.match(from, /^(react|\.\/dust-(facts|world|engine|colors)|\.\.\/lib\/motion|\.\.\/shell\/theme)$/, f);
  }
  const chat = fs.readFileSync(path.join(DIR, '..', 'surfaces', 'Chat.tsx'), 'utf8');
  assert.deepEqual(chat.match(/tellDust\(.*?\)/g), ['tellDust({ messages: said, waiting: waits })']);
  assert.match(chat, /const said = chat\.archived \+ messages\.length;/);
  assert.match(chat, /const waits = .* \? 1 : 0;/);
});

test('on the page: unseen by a screen reader, untouched by a finger, and it reads no text while the page changes', () => withDom(server, {}, async (d) => {
  const { DustLayer } = await d.ssr('/src/v2/dust/DustLayer.tsx');
  const { tellDust } = await d.ssr('/src/v2/dust/dust-facts.ts');
  let pictures = 0;
  d.w.HTMLCanvasElement.prototype.getContext = () => ({ setTransform() {}, clearRect() { pictures += 1; }, fillRect() {}, fillStyle: '' });
  for (const [k, v] of Object.entries({ '--bg': '#000', '--text': '#fff', '--text-subtle': '#999', '--accent': '#d97a8b' })) d.w.document.documentElement.style.setProperty(k, v);
  const box = { main: [0, 0, 393, 760], composer: [16, 640, 377, 740], thread: [0, 56, 393, 300], dock: [0, 620, 393, 760] };
  d.w.Element.prototype.getBoundingClientRect = function rect() { const [left, top, right, bottom] = box[this.tagName === 'MAIN' ? 'main' : this.className] ?? [0, 0, 0, 0]; return { left, top, right, bottom, width: right - left, height: bottom - top }; };
  d.w.Range.prototype.getClientRects = () => [d.q('.thread').getBoundingClientRect()];
  const h = d.React.createElement;
  const main = (here) => h('main', null, h('div', { className: 'thread' }, 'Is there life on a balcony?'), h('div', { className: 'dock' }, h('div', { className: 'composer' })), h(DustLayer, { here, moving: false }));
  await d.mount(main(true));
  const read = [];
  for (const [proto, names] of [[d.w.Node.prototype, ['textContent', 'nodeValue']], [d.w.CharacterData.prototype, ['data']], [d.w.Element.prototype, ['innerHTML', 'outerHTML']]]) for (const name of names) {
    const was = Object.getOwnPropertyDescriptor(proto, name);
    Object.defineProperty(proto, name, { ...was, get() { read.push(name); return was.get.call(this); } });
  }
  const before = pictures;
  await d.act(() => tellDust({ messages: 5, waiting: 0 }));
  await d.act(() => { box.thread[3] = 400; d.q('.thread').dispatchEvent(new d.w.Event('scroll')); });
  await d.settle(80);
  assert.ok(pictures > before);
  assert.deepEqual(read, []);
  const c = d.q('canvas.dust');
  assert.equal(c.getAttribute('aria-hidden'), 'true');
  assert.match(code('../dust/dust.css'), /\.dust \{[^}]*pointer-events: none/);
  assert.match(code('../dust/dust.css'), /forced-colors: active\) \{ \.dust \{ display: none/);
  const same = pictures;
  await d.act(() => tellDust({ messages: 5, waiting: 0 }));
  await d.act(() => { d.q('.thread').dispatchEvent(new d.w.Event('scroll')); });
  await d.settle(80);
  assert.equal(pictures, same, 'nothing changed: nothing is drawn');
}));

test('the switch: on by default, also for a look saved before there was one', async () => {
  const { DEFAULT_APPEARANCE, resolveAppearance } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  assert.equal(DEFAULT_APPEARANCE.movingBackground, true);
  assert.equal(resolveAppearance({ preset: 'pine' }).movingBackground, true);
  assert.equal(resolveAppearance({ movingBackground: false }).movingBackground, false);
});
