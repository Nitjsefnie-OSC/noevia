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

test('fresh ink is readable from its first moment on every theme', () => {
  const src = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8'); const at = src.indexOf('export const PRESETS');
  const low = [];
  for (const [mode, oled] of THEMES) for (const [, preset] of src.slice(at, src.indexOf('] as const;', at)).matchAll(/id: '([a-z]+)'/g)) {
    const vars = rootVars({ mode, oled, preset });
    const got = contrastOf(resolve('var(--ink-fresh)', vars), resolve('var(--bg)', vars));
    if (got < 4.5) low.push(`${mode}/${preset} ${got.toFixed(2)}:1`);
  }
  assert.deepEqual(low, []);
  assert.equal([...css.matchAll(/::highlight\(nv-ink-(\d)\) \{ color: [^;]+; \}/g)].length, 10, 'colour is all a highlight sets');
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
      await d.act(async () => { set({ t: 'Hello there, you two', live: false }); });
      assert.equal(marks.size, 0, 'a finished reply is only text');
    } finally { [global.CSS, global.Highlight, global.requestAnimationFrame, global.cancelAnimationFrame, performance.now] = saved; }
  });
});
