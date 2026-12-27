'use strict';
// Glass: one recipe, readable over the worst page there can be, solid where it should be.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { filtered, rootVars, resolve, over, contrastOf } = require('./css-color-eval.cjs');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const decls = (body) => Object.fromEntries([...body.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
const TAME = { dark: css.match(/--see-tame: (brightness\([\d.]+\)); --bar-tame/)[1], light: css.match(/:root\[data-theme="light"\] \{ --see-tame: ([^;]+);/)[1] };
const GLASS = decls(css.match(/\n\.nv-glass \{([^}]*)\}/)[1]);
const presets = () => {
  const src = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8');
  const at = src.indexOf('export const PRESETS');
  return [...src.slice(at, src.indexOf('] as const;', at)).matchAll(/id: '([a-z]+)'/g)].map((m) => m[1]);
};
// The evaluator reads rules without their media query, so the desktop strengths are taken from their own blocks: the first of each theme.
const desktop = ['dark', 'light'].map((m) => css.slice(css.indexOf(`\n[data-theme="${m}"] {`)).match(/--glass-strength: (\d+%)/)[1]);

test('every text role is AA on the glass over a white page (dark) or a black one (light), and on its solid fills, on every preset, desktop and phone', () => {
  assert.ok(presets().length >= 10);
  for (const [mode, oled] of [['dark', false], ['dark', true], ['light', false]]) for (const preset of presets()) {
    const vars = rootVars({ mode, oled, preset });
    const strength = desktop[mode === 'dark' ? 0 : 1];
    const outer = { ...vars };
    for (const s of ['danger', 'warning', 'success']) outer[`--${s}-lift`] = `#${resolve(`var(--${s}-lift)`, vars).rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;
    // .nv-glass reads the page's own --glass-base; the roles it sets are worked out from that.
    const base = resolve('var(--glass-base)', outer);
    const hex = `#${base.rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;
    for (const k of ['card', 'field', 'chosen']) outer[`--glass-${k}`] = `#${resolve(`var(--glass-${k})`, vars).rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;
    const inside = { ...outer, ...GLASS, '--glass-base': hex, '--text': outer['--text'] };
    const page = filtered(over(resolve('var(--glass-scrim)', outer), { rgb: mode === 'dark' ? [255, 255, 255] : [0, 0, 0], alpha: 1 }), TAME[mode]);
    const glass = over(resolve(`color-mix(in oklab, ${hex} ${strength}, transparent)`, {}), page);
    const name = `${oled ? 'true black' : mode}/${preset}`;
    for (const role of ['--text', '--text-muted', '--text-subtle', '--danger', '--warning', '--success']) for (const [where, ground] of [['glass', glass], ['card', resolve('var(--surface)', inside)], ['field', resolve('var(--field)', inside)], ['chosen row', resolve('var(--selected)', inside)]]) {
      const got = contrastOf(resolve(`var(${role})`, inside), ground);
      assert.ok(got >= 4.5, `${name}: ${role} on the ${where} is ${got.toFixed(2)}:1`);
    }
    // A tint of the word's own colour ("Restore defaults", a notice) sits on the solid card, not on what is behind.
    for (const role of ['danger', 'warning', 'success']) {
      const rule = css.match(new RegExp(`\\.nv-glass :is\\(\\.bg-${role}\\\\/10[^{]*\\{ background-color: ([^;]+);`));
      assert.ok(rule, `${role}: the tint has its own ground on the glass`);
      const got = contrastOf(resolve(`var(--${role})`, inside), resolve(rule[1], inside));
      assert.ok(got >= 4.5, `${name}: --${role} on its own tint is ${got.toFixed(2)}:1`);
    }
  }
});

test('Transparency "More": lets more through than any of today\'s strengths and still every text role is AA over the worst page, on every theme; "Off" is solid', () => {
  const more = decls(css.match(/:root\[data-transparency="more"\]:not\(\[data-custom\]\) \.nv-glass \{([^}]*)\}/)[1]);
  const strength = { dark: css.match(/:root\[data-transparency="more"\]:not\(\[data-custom\]\) \{ --glass-strength: (\d+)%; \}/)[1], light: css.match(/:root\[data-transparency="more"\]\[data-theme="light"\]:not\(\[data-custom\]\) \{ --glass-strength: (\d+)%; \}/)[1] };
  assert.ok(Number(strength.dark) <= 32 && Number(strength.light) <= 42);
  const hexOf = (c) => `#${c.rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;
  for (const [mode, oled] of [['dark', false], ['dark', true], ['light', false]]) for (const preset of presets()) {
    const vars = rootVars({ mode, oled, preset }); const outer = { ...vars };
    for (const s of ['danger', 'warning', 'success']) outer[`--${s}-lift`] = hexOf(resolve(`var(--${s}-lift)`, vars));
    const base = hexOf(resolve('var(--glass-base)', outer)); for (const k of ['card', 'field', 'chosen']) outer[`--glass-${k}`] = hexOf(resolve(`var(--glass-${k})`, vars));
    const inside = { ...outer, ...GLASS, ...more, '--glass-base': base, '--text': outer['--text'] };
    const page = filtered(over(resolve('var(--glass-scrim)', outer), { rgb: mode === 'dark' ? [255, 255, 255] : [0, 0, 0], alpha: 1 }), TAME[mode]);
    const glass = over(resolve(`color-mix(in oklab, ${base} ${strength[mode]}%, transparent)`, {}), page);
    for (const role of ['--text', '--text-muted', '--text-subtle', '--danger', '--warning', '--success']) for (const [where, ground] of [['glass', glass], ['card', resolve('var(--surface)', inside)], ['chosen row', resolve('var(--selected)', inside)]]) {
      const got = contrastOf(resolve(`var(${role})`, inside), ground); assert.ok(got >= 4.5, `${mode}/${preset}: ${role} on the ${where} is ${got.toFixed(2)}:1`);
    }
  }
  assert.match(css, /:root\[data-transparency\]:not\(\[data-transparency="off"\], \[data-custom\], \[data-glass="solid"\]\) \.nv-glass \{/, 'see-through only where it was chosen');
  // The little pictures use the strengths they stand for.
  for (const [sel, n] of [['.glass-mini', 48], ['[data-theme="light"] .glass-mini', 60], ['.glass-mini[data-t="more"]', strength.dark], ['[data-theme="light"] .glass-mini[data-t="more"]', strength.light]]) assert.ok(css.includes(`${sel} { --t: ${n}%; }`), sel);
});

test('A little is far from More, the same on a phone and a computer', () => {
  assert.deepEqual(desktop, ['48%', '60%']); assert.doesNotMatch(css, /@media \(max-width: 767px\) \{\s*:root, \[data-theme="dark"\] \{ --glass-strength/);
});

test('what is behind is seen: its colour and shape through a blur no word can be read through, and no edge or rim of its own (owner, 2026-12-24)', () => {
  const px = [...css.matchAll(/--glass-blur: (\d+)px/g)].map((m) => Number(m[1]));
  assert.equal(px.length, 2, 'A little, and More'); assert.ok(px.every((x) => x >= 10 && x <= 28), String(px));
  assert.match(css, /backdrop-filter: blur\(var\(--glass-blur\)\) saturate\(1\.4\) var\(--see-tame\)/); assert.doesNotMatch(css, /--glass-(?:edge|rim)/);
});

test('solid without support, when less transparency is asked for, on a slow device, under own colours and in forced colours', () => {
  const recipe = css.match(/\n\.nv-glass \{([^}]*)\}/)[1];
  assert.match(recipe, /background: var\(--glass-base\)/, 'the starting point is solid');
  assert.doesNotMatch(recipe, /backdrop-filter/);
  assert.match(css, /@supports \(backdrop-filter: blur\(1px\)\)[^{]*\{\s*:root\[data-transparency\]:not\(\[data-transparency="off"\], \[data-custom\], \[data-glass="solid"\]\) \.nv-glass/);
  assert.match(css, /@media \(prefers-reduced-transparency: reduce\) \{[^}]*\.nv-glass \{ background: var\(--glass-base\); -webkit-backdrop-filter: none; backdrop-filter: none; \}/);
  assert.match(css, /@media \(forced-colors: active\) \{[^}]*\.nv-glass \{ background: Canvas;/);
});

test('glass is for sheets and Settings only: no message, card, box or approval uses it', () => {
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const users = walk(V2).filter((f) => f.endsWith('.tsx') && /nv-glass\b(?!-)/.test(fs.readFileSync(f, 'utf8'))).map((f) => path.relative(V2, f)).sort();
  assert.deepEqual(users, ['components/ui/dialog.tsx', 'components/ui/drawer.tsx']);
  const asks = walk(V2).filter((f) => f.endsWith('.tsx') && /<DialogContent\b[^>]*?\n\s+glass\n/.test(fs.readFileSync(f, 'utf8'))).map((f) => path.relative(V2, f));
  assert.deepEqual(asks, ['shell/SettingsDialog.tsx']);
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
test('the slow-device rule', async () => {
  await withDom(server, {}, async (d) => {
    const { smallDevice, tooSlow } = await d.ssr('/src/v2/shell/glass.ts');
    assert.equal(smallDevice({}), false, 'an iPhone says nothing and keeps the glass');
    assert.equal(smallDevice({ deviceMemory: 2 }), true);
    assert.equal(smallDevice({ connection: { saveData: true } }), true);
    assert.equal(tooSlow(Array(24).fill(16)), false);
    assert.equal(tooSlow([...Array(6).fill(120), ...Array(18).fill(17)]), false, 'opening the sheet does not count');
    assert.equal(tooSlow(Array(24).fill(50)), true);
    assert.equal(tooSlow([50, 50]), false, 'too few to say');
  });
});

test('the frames are counted while a sheet is on screen: a closed one decides nothing, slow frames after opening turn it solid', async () => {
  await withDom(server, {}, async (d) => {
    const { Drawer, DrawerContent, DrawerTitle } = await d.ssr('/src/v2/components/ui/drawer.tsx');
    // Frames under the test's own clock.
    const queue = new Map(); let id = 0; let now = 0;
    const real = [global.requestAnimationFrame, global.cancelAnimationFrame];
    global.requestAnimationFrame = (f) => { queue.set(++id, f); return id; };
    global.cancelAnimationFrame = (n) => { queue.delete(n); };
    const frames = (count, ms) => d.act(async () => { for (let i = 0; i < count; i++) { now += ms; const due = [...queue.values()]; queue.clear(); for (const f of due) f(now); } });
    const glass = () => d.w.document.documentElement.dataset.glass;
    const h = d.React.createElement;
    let show;
    const Host = () => { const [open, setOpen] = d.React.useState(false); show = setOpen; return h(Drawer, { open, onOpenChange: setOpen }, h(DrawerContent, null, h(DrawerTitle, null, 'More'), 'Hello')); };
    const root = d.w.document.documentElement;
    try {
      await d.mount(h(Host));
      await frames(60, 120);
      assert.equal(glass(), undefined, 'a slow page load with every sheet closed decides nothing');
      await d.act(async () => { show(true); });
      assert.ok(d.w.document.querySelector('[data-slot="drawer-content"]'), 'the sheet is open');
      assert.equal(queue.size, 0, 'with Transparency off nothing is counted'); await frames(60, 80); assert.equal(glass(), undefined);
      await d.act(async () => { root.dataset.transparency = 'off'; await new Promise((r) => setTimeout(r, 0)); }); assert.equal(queue.size, 0);
      // Switched on while the sheet is open (that is where Settings has the choice): now it looks.
      await d.act(async () => { root.dataset.transparency = 'more'; await new Promise((r) => setTimeout(r, 0)); });
      await frames(10, 80);
      assert.equal(glass(), undefined, 'not after a few frames');
      await frames(30, 80);
      assert.equal(glass(), 'solid');
    } finally { [global.requestAnimationFrame, global.cancelAnimationFrame] = real; }
  });
});
