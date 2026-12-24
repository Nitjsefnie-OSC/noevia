'use strict';
// One small light: at Send when there is something to send, at the shield while an approval waits, otherwise none. And fresh ink: the newest words of a
// reply cool from the theme's light tone, without touching the text.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { rootVars, resolve, over, contrastOf } = require('./css-color-eval.cjs');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const pick = (re) => { const m = css.match(re); assert.ok(m, String(re)); return m[1]; };
const LIGHTS = {
  burgundy: pick(/:root:not\(\[data-preset\]\):not\(\[data-custom\]\), \[data-preset=\"burgundy\"\] \{ --send-light: (#\w{6}); \}/),
  ...Object.fromEntries(['cobalt', 'terracotta', 'pine', 'slate', 'violet', 'espresso', 'rose', 'graphite', 'matcha'].map((p) => [p, pick(new RegExp(`\\[data-preset="${p}"\\] \\{ --send-light: (#\\w{6}); \\}`))])),
};
const PCT = { dark: pick(/--send-glow-pct: (\d+%); \}\n:root\[data-theme="light"\]/), light: pick(/:root\[data-theme="light"\] \{ --send-glow-pct: (\d+%); \}/) };
const THEMES = [['dark', true], ['dark', false], ['light', false]];
/** The alpha of a gradient at `px` from its centre, from the rule itself. */
function fade(rule) {
  const reach = Number(rule.match(/circle (?:var\(--send-reach, )?(\d+)px/)[1]);
  const stops = [[0, 1], ...[...rule.matchAll(/\) (\d+)%, transparent\) (\d+)%/g)].map((m) => [Number(m[2]) / 100 * reach, Number(m[1]) / 100]), [reach, 0]];
  return { reach, at: (px) => { for (let i = 1; i < stops.length; i++) if (px <= stops[i][0]) { const [[a, x], [b, y]] = [stops[i - 1], stops[i]]; return x + (y - x) * (px - a) / (b - a); } return 0; } };
}
const SEND = css.match(/\n([^{}\n]*\.composer:has[^{}\n]*) \{\s*background-image: (radial-gradient[^;]+);\s*\}/);
const SHIELD = css.match(/\n([^{}\n]*\.nv-approval) \{\s*background-image: (radial-gradient[^;]+);\s*\}/);

test('each of the ten themes has a light of its own, dark and light; own colours have none', () => {
  assert.equal(new Set(Object.values(LIGHTS)).size, 10);
  assert.equal([...css.matchAll(/--send-light:/g)].length, 10);
});

test('one light at a time: an approval first, then what you wrote, otherwise dark; never behind Stop, and off with the glow switched off', () => {
  assert.equal(SEND[1], ':root:not([data-ambient="off"]):not(:has([data-approval="open"])) .composer:has([data-control="send"]:enabled):not(:has(.stop))');
  assert.equal(SHIELD[1], ':root:not([data-ambient="off"]) .nv-approval');
  for (const r of [SEND, SHIELD]) { assert.doesNotMatch(r[0], /animation|transition/); assert.match(r[2], /transparent 100%\)$/); }
  assert.equal(fade(SEND[2]).reach, 101); assert.equal(fade(SHIELD[2]).reach, 71);
  for (const q of ['prefers-reduced-transparency: reduce', 'forced-colors: active']) assert.ok(new RegExp(`@media \\(${q}\\) \\{ (?::root){3} (?:\\.composer){5}, :root:root \\.nv-approval\\.nv-approval \\{ background-image: none; \\} \\}`).test(css), q);
});

test('text over the light is 4.5:1 in each of the ten, dark, true black and light', () => {
  const low = []; const send = fade(SEND[2]);
  for (const [mode, oled] of THEMES) for (const [preset, light] of Object.entries(LIGHTS)) {
    const vars = { ...rootVars({ mode, oled, preset }), '--send-light': light, '--l': `color-mix(in oklab, ${light} ${(mode === 'dark' && css.match(new RegExp(`:root\\[data-theme="dark"\\]\\[data-preset="${preset}"\\] \\{ --send-glow-pct: (\\d+%)`))?.[1]) || PCT[mode]}, transparent)` };
    const box = resolve('var(--elevated)', vars); const glow = resolve('var(--l)', vars);
    // Your words at the brightest point, the model's name from the edge of the button on (22px, and it keeps 4px). The faintest grey is only used above the row of buttons (a note on a file), never beside Send.
    for (const [role, px] of [['text', 0], ['text-muted', 26], ['text-subtle', 64]]) {
      const got = contrastOf(resolve(`var(--${role})`, vars), over({ ...glow, alpha: glow.alpha * send.at(px) }, box));
      if (got < 4.5) low.push(`${mode}${oled ? ' black' : ''}/${preset}: --${role} ${got.toFixed(2)}:1`);
    }
  }
  assert.deepEqual(low, []);
});

test('every word on an approval is 4.5:1 at the brightest point of its amber light, dark, true black and light', () => {
  const block = (sel) => Object.fromEntries([...css.slice(css.indexOf(`\n${sel} {`)).match(/\{([^}]*)\}/)[1].matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
  const dark = block('.nv-approval');
  for (const [name, vars] of Object.entries({ dark, black: { ...dark, ...block(':root[data-oled] .nv-approval') }, light: { ...dark, ...block('[data-theme="light"] .nv-approval') } })) {
    const lit = over(resolve(vars['--approval-light'], vars), resolve(vars['--surface'], vars));
    for (const role of ['--text', '--text-muted', '--text-subtle', '--warning', '--danger', '--success']) { const got = contrastOf(resolve(vars[role], vars), lit); assert.ok(got >= 4.5, `${name}: ${role} ${got.toFixed(2)}:1`); }
  }
});

test('Terracotta\'s light is red-orange, well away from the amber of an approval', () => {
  const hue = (h) => { const [r, g, b] = resolve(h, {}).rgb; const max = Math.max(r, g, b); const min = Math.min(r, g, b); return ((max === r ? (g - b) / (max - min) : 2) * 60 + 360) % 360; };
  assert.ok(hue('#e0921e') - hue(LIGHTS.terracotta) >= 18);
});

const STEPS = [...css.matchAll(/::highlight\(nv-ink-(\d)\) \{ color: (color-mix\(in oklab, var\(--ink-fresh\) (\d+)%, var\(--text\)\)); \}/g)];
test('fresh ink is 4.5:1 at each of its ten steps, on the page, a card and a raised card, on every theme, dark, true black and light', () => {
  assert.equal(STEPS.length, 10); assert.equal(Number(STEPS[0][3]), 100);
  const src = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8'); const at = src.indexOf('export const PRESETS');
  const low = []; let measured = 0;
  for (const [mode, oled] of THEMES) for (const [, preset] of src.slice(at, src.indexOf('] as const;', at)).matchAll(/id: '([a-z]+)'/g)) {
    const vars = rootVars({ mode, oled, preset });
    for (const [, n, value] of STEPS) for (const ground of ['bg', 'surface', 'elevated']) { measured++; const got = contrastOf(resolve(value, vars), resolve(`var(--${ground})`, vars)); if (got < 4.5) low.push(`${mode}${oled ? ' black' : ''}/${preset} step ${n} on ${ground} ${got.toFixed(2)}:1`); }
  }
  assert.deepEqual(low, []); assert.equal(measured, 900);
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('ink: words that come together cool together, a word in two pieces is one word, links and code keep their colour, and only the end is lit', async () => {
  await withDom(server, {}, async (d) => {
    const { arrive, inkRanges, inkStep, INK_MS, INK_STEPS, INK_MAX_CHARS } = await d.ssr('/src/v2/lib/fresh-ink.ts');
    const doc = d.w.document; global.NodeFilter ??= d.w.NodeFilter;
    let runs = arrive([], 0, 5, 1000);
    runs = arrive(runs, 5, 9, 1040);
    assert.deepEqual(runs, [{ from: 0, to: 9, at: 1000 }], 'one handful');
    runs = arrive(runs, 9, 20, 1300);
    assert.equal(runs.length, 2);
    assert.equal(arrive(runs, 20, 25, 1000 + INK_MS + 10).length, 2, 'the first has cooled and is forgotten');
    assert.deepEqual([inkStep(0), inkStep(INK_MS)], [0, INK_STEPS]);
    const el = doc.createElement('div'); el.innerHTML = '<p>Ferns love the bal<b>cony</b> and <a>this link</a> too</p>';
    const len = el.textContent.length;
    const words = (map) => [...map].map(([k, rs]) => [k, rs.map(String).join('|')]);
    const got = words(inkRanges(el, [{ from: 0, to: 13, at: 0 }, { from: len - 4, to: len, at: 350 }], 350));
    assert.deepEqual(got[0], [0, ' too']);
    assert.equal(got[1][0], 5); assert.deepEqual(got[1][1].split('|').sort(), [' and ', 'Ferns love the bal', 'cony']);
    const cut = doc.createElement('p'); cut.textContent = 'one balcony';
    assert.deepEqual(words(inkRanges(cut, [{ from: 7, to: 11, at: 0 }], 0)), [[0, 'balcony']], 'back to the start of the word');
    const long = doc.createElement('p'); long.textContent = 'x '.repeat(2000);
    const lit = [...inkRanges(long, [{ from: 0, to: 4000, at: 0 }], 0).values()].flat().map(String).join('').length;
    assert.ok(lit <= INK_MAX_CHARS + 1, `${lit} characters`);
  });
});

test('ink under one\'s own colours: at each step no harder to read than 4.5:1, or than the text itself where that is less', async () => {
  const { inkTone, customRootState, contrastIssues } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  const picks = [['#202030', '#2a2a3a', '#eeeeee', '#aa3344'], ['#101010', '#1b1b1b', '#f0f0f0', '#7a2233'], ['#faf7ef', '#efe9db', '#23201a', '#e8b030'], ['#ffffff', '#f3f3f3', '#111111', '#9a9a9a'], ['#000000', '#111111', '#ffffff', '#0000ff'], ['#fdf6e3', '#eee8d5', '#3b4a50', '#cb4b16'], ['#808080', '#777777', '#ffffff', '#ff00ff']];
  for (const [bg, surface, text, accent] of picks) for (const trueBlack of [false, true]) {
    const c = { bg, surface, text, accent }; const state = customRootState(c, trueBlack);
    const vars = rootVars({ mode: state.mode, oled: state.oled, custom: true, inline: state.vars });
    for (const [, n, value] of STEPS) for (const ground of ['bg', 'surface']) {
      const g = resolve(`var(--${ground})`, vars); const got = contrastOf(resolve(value, vars), g); const plain = contrastOf(resolve('var(--text)', vars), g);
      assert.ok(got >= Math.min(4.5, plain) - 0.01, `${JSON.stringify(c)} black ${trueBlack} step ${n} on ${ground}: ${got.toFixed(2)}, the text ${plain.toFixed(2)}`);
    }
  }
  assert.notEqual(inkTone({ bg: '#101010', surface: '#1b1b1b', text: '#f0f0f0', accent: '#d97a8b' }), '#f0f0f0', 'where there is room it has the accent');
  void contrastIssues;
});

test('text without spaces: only what is new is lit, never the paragraph', async () => {
  await withDom(server, {}, async (d) => {
    const { inkRanges, INK_MAX_CHARS, INK_WORD_CHARS } = await d.ssr('/src/v2/lib/fresh-ink.ts'); global.NodeFilter ??= d.w.NodeFilter;
    const lit = (text, from) => { const p = d.w.document.createElement('p'); p.textContent = text; return [...inkRanges(p, [{ from, to: text.length, at: 0 }], 0).values()].flat().map(String).join(''); };
    assert.equal(lit('阳台上没有太阳也可以种蕨类植物'.repeat(30), 440), '阳台上没有太阳也可以种蕨类植物'.repeat(30).slice(440), 'Chinese');
    const address = `https://example.org/${'a'.repeat(300)}`; assert.equal(lit(address, 310), address.slice(310), 'a long address');
    assert.equal(lit('x'.repeat(5000), 0).length, INK_MAX_CHARS, 'one long line, all at once');
    assert.ok(lit('x'.repeat(5000), 4790).length <= INK_MAX_CHARS);
    const word = 'w'.repeat(INK_WORD_CHARS - 2); assert.equal(lit(`one ${word}`, 4 + word.length - 1), word, 'an ordinary long word is still one word');
    assert.equal(lit(`one ${'w'.repeat(60)}`, 63), 'w', 'longer than any word: only the new piece');
  });
});

test('ink in a live reply: lit, cooled, then nothing runs; the text on the page is untouched; none with less motion', async () => {
  await withDom(server, {}, async (d) => {
    const { useFreshInk } = await d.ssr('/src/v2/lib/fresh-ink.ts');
    const saved = [global.CSS, global.Highlight, global.requestAnimationFrame, global.cancelAnimationFrame, performance.now];
    global.NodeFilter ??= d.w.NodeFilter;
    const marks = new Map(); let now = 0; let queue = []; let asked = 0;
    try {
      global.CSS = { highlights: marks }; global.Highlight = class { constructor(...r) { this.ranges = r; } };
      global.requestAnimationFrame = (f) => { asked++; queue.push(f); return queue.length; }; global.cancelAnimationFrame = () => { queue = []; };
      performance.now = () => now;
      const tick = (ms) => { now += ms; const q = queue; queue = []; for (const f of q) f(now); };
      let set;
      const Host = () => { const [s, put] = d.React.useState({ t: 'Hello', live: true }); set = put; const ref = d.React.useRef(null); useFreshInk(ref, s.t.length, s.live); return d.React.createElement('p', { ref, id: 'r' }, s.t); };
      await d.mount(d.React.createElement(Host));
      const lit = () => [...marks.values()].flatMap((h) => h.ranges.map(String)).join('');
      assert.equal(lit(), 'Hello');
      const html = d.q('#r').outerHTML;
      for (let i = 0; i < 20; i++) tick(50);
      assert.equal(marks.size, 0, 'cooled'); assert.equal(queue.length, 0, 'and nothing runs');
      assert.equal(d.q('#r').outerHTML, html);
      await d.act(async () => { set({ t: 'Hello there', live: true }); });
      assert.equal(lit(), ' there', 'the word before it is not lit again');
      for (let i = 0; i < 20; i++) tick(50);
      d.w.document.documentElement.dataset.motion = 'reduce'; asked = 0;
      await d.act(async () => { set({ t: 'Hello there, you', live: true }); });
      assert.equal(marks.size, 0); assert.equal(asked, 0);
      delete d.w.document.documentElement.dataset.motion;
      await d.act(async () => { set({ t: 'Hello there, you **two', live: true }); }); assert.match(lit(), /two/);
      await d.act(async () => { set({ t: 'Hello there, you two', live: true }); }); assert.match(lit(), /two/, 'shorter by its marks, and still lit');
      for (let i = 0; i < 20; i++) tick(50);
      assert.equal(queue.length, 0);
      await d.act(async () => { set({ t: 'Hello there, you two and all', live: false }); });
      assert.equal(marks.size, 0, 'a finished reply is only text');
    } finally { [global.CSS, global.Highlight, global.requestAnimationFrame, global.cancelAnimationFrame, performance.now] = saved; }
  });
});
