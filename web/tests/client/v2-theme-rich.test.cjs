'use strict';
// Richer colors: Cobalt, Pine and Terracotta with a tint of their own, and a glow behind Send. Off until switched on, readable everywhere, and nothing that
// asks, warns or stops takes a colour from it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { rootVars, resolve, over, contrastOf } = require('./css-color-eval.cjs');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const V2 = path.join(ROOT, 'src', 'v2');
const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const RICH = ['cobalt', 'pine', 'terracotta'];
const THEMES = [['dark', true], ['dark', false], ['light', false]];
const rgb = (v, vars = {}) => resolve(v, vars).rgb.map(Math.round);

function grounds(vars) {
  const solid = Object.fromEntries(['bg', 'surface', 'elevated'].map((k) => [k, resolve(`var(--${k})`, vars)]));
  if (vars['--send-glow']) solid.glow = over(resolve('var(--send-glow)', vars), solid.elevated);
  return solid;
}

test('every text and signal colour is 4.5:1 on every surface and on the brightest point of the glow, in light, dark and true black', () => {
  const low = []; let measured = 0;
  for (const [mode, oled] of THEMES) for (const preset of RICH) {
    const vars = rootVars({ mode, oled, preset, rich: true });
    const name = `${oled ? 'true black' : mode}/${preset}`;
    const need = (role, where, ground, floor = 4.5) => { measured++; const got = contrastOf(resolve(`var(--${role})`, vars), ground); if (got < floor) low.push(`${name}: --${role} on ${where} ${got.toFixed(2)}:1`); };
    for (const [where, ground] of Object.entries(grounds(vars))) {
      for (const role of ['text', 'text-muted', 'text-subtle', 'accent', 'warning', 'danger', 'success']) need(role, where, ground);
      for (const wash of ['field', 'field-hover', 'hover', 'selected']) for (const role of ['text', 'text-muted']) need(role, `${wash} over ${where}`, over(resolve(`var(--${wash})`, vars), ground));
    }
    for (const where of ['bg', 'surface']) for (const wash of ['hover', 'selected']) need('text-subtle', `${wash} over ${where}`, over(resolve(`var(--${wash})`, vars), resolve(`var(--${where})`, vars)));
    need('border-strong', 'bg', resolve('var(--bg)', vars), 3);
    need('accent-fg', 'accent', resolve('var(--accent)', vars));
    // The words of a notice on their own tint.
    const amber = mode === 'light' ? resolve(css.match(/\[data-theme="light"\]\[data-rich\] :is\(\.bg-warning\\\/10, \.bg-warning\\\/15\) \{ background-color: ([^;]+);/)[1], vars) : over({ ...resolve('var(--warning)', vars), alpha: 0.15 }, resolve('var(--elevated)', vars));
    need('warning', 'its own tint', amber);
    need('warning', 'warn-soft', resolve('var(--warn-soft)', vars));
  }
  assert.deepEqual(low, []);
  assert.ok(measured > 400, `${measured} pairs`);
});

test('the memory bar keeps its two tones 3:1 apart and 3:1 from the card', () => {
  for (const [mode, oled] of THEMES) for (const preset of RICH) {
    const vars = rootVars({ mode, oled, preset, rich: true });
    const card = resolve('var(--surface)', vars); const track = over(resolve('var(--field)', vars), card);
    const [a, b] = [resolve('var(--seg-model)', vars), resolve('var(--seg-kv)', vars)];
    for (const [what, got] of [['tones', contrastOf(a, b)], ['model on track', contrastOf(a, track)], ['kv on track', contrastOf(b, track)], ['model on card', contrastOf(a, card)], ['kv on card', contrastOf(b, card)],
      ...[3, 4, 5, 6].map((n) => [`device ${n}`, contrastOf(resolve(`var(--seg-dev-${n})`, vars), track)])]) assert.ok(got >= 3, `${mode} ${oled} ${preset}: ${what} ${got.toFixed(2)}:1`);
  }
});

test('it changes the page and the cards, not only the accent; true black stays #000000; the plain theme of the same name is what it was', () => {
  const was = { cobalt: ['#0e1320', '#7aa2ff', '#f6f8fc', '#2f5bd3'], pine: ['#101814', '#6fc29a', '#f5f8f4', '#2d7a52'], terracotta: ['#1a1714', '#e08a63', '#faf6f0', '#a84b28'] };
  for (const preset of RICH) {
    const plain = { dark: rootVars({ mode: 'dark', preset }), light: rootVars({ mode: 'light', preset }) };
    assert.deepEqual([plain.dark['--bg'], plain.dark['--accent'], plain.light['--bg'], plain.light['--accent']], was[preset]);
    for (const [mode, oled] of THEMES) {
      const [a, b] = [false, true].map((rich) => rootVars({ mode, oled, preset, rich }));
      assert.equal(a['--send-glow'], undefined);
      for (const k of oled ? ['surface', 'elevated'] : ['bg', 'surface', 'elevated']) assert.notDeepEqual(rgb(`var(--${k})`, a), rgb(`var(--${k})`, b), `${mode} ${preset} --${k}`);
      if (oled) assert.deepEqual(rgb('var(--bg)', b), [0, 0, 0]);
    }
  }
  assert.doesNotMatch(css.replace(/[^{}]*data-rich[^{}]*\{[^{}]*\}/g, ''), /--send-glow:/, 'only the richer themes have a glow');
});

test('no richer theme sets a warning, danger or success colour, and the approval card has its own', () => {
  const blocks = [...css.matchAll(/\n([^{}]*data-rich[^{}]*)\{([^{}]*)\}/g)];
  assert.ok(blocks.length >= 7);
  for (const [, sel, body] of blocks) {
    assert.doesNotMatch(body, /--(warning|danger|success|approval-edge)\s*:/, sel);
    assert.doesNotMatch(sel, /nv-approval/, sel);
    if (/\.stop\s*$/.test(sel)) assert.equal(body.trim(), 'background-color: color-mix(in oklab, var(--text) 11%, transparent);', 'Stop is the neutral it always was');
  }
});

test('the glow: 160px at most, inside the message box, 12% and 8%, none for Terracotta, still, only with something to send, never behind Stop, out when the glow is off, none with less transparency or forced colours', () => {
  const rule = css.match(/\n([^{}\n]*\.composer[^{}\n]*) \{\s*background-image: (radial-gradient[^;]+);\s*\}/);
  assert.ok(rule, 'one rule draws it');
  assert.match(rule[1], /^:root\[data-rich\]:not\(\[data-ambient="off"\]\) \.composer:has\(\[data-control="send"\]:enabled\):not\(:has\(\.stop\)\)$/);
  assert.ok(Number(rule[2].match(/circle (\d+)px/)[1]) <= 160);
  assert.match(rule[2], /transparent 100%\)$/);
  assert.doesNotMatch(rule[0], /animation|transition/);
  const alpha = (preset, mode) => { const v = rootVars({ mode, preset, rich: true }); return v['--send-glow'] ? resolve('var(--send-glow)', v).alpha : 0; };
  for (const mode of ['dark', 'light']) {
    assert.ok(Math.abs(alpha('cobalt', mode) - 0.12) < 1e-6 && Math.abs(alpha('pine', mode) - 0.08) < 1e-6);
    assert.equal(alpha('terracotta', mode), 0);
  }
  for (const q of ['prefers-reduced-transparency: reduce', 'forced-colors: active']) assert.ok(new RegExp(`@media \\(${q}\\) \\{ (?::root){3}\\[data-rich\\] (?:\\.composer){5} \\{ background-image: none; \\} \\}`).test(css), q);
});

test('all nine languages have the words', () => {
  const dir = path.join(V2, 'i18n', 'settings');
  const files = fs.readdirSync(dir).filter((f) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(f) && f !== 'en-US.ts');
  assert.equal(files.length, 9);
  const words = files.map((f) => fs.readFileSync(path.join(dir, f), 'utf8').match(/"settings\.theme\.rich": "([^"]+)"/)?.[1]);
  assert.ok(words.every(Boolean)); assert.equal(new Set(words).size, 9);
});

test('before paint: only a saved "on" for one of the three', () => {
  const { JSDOM } = require('jsdom');
  const boot = (appearance) => {
    const w = new JSDOM('<!doctype html><html></html>', { runScripts: 'outside-only', url: 'http://localhost/' }).window;
    w.matchMedia = () => ({ matches: false });
    w.localStorage.setItem('noevia.v2.appearance', JSON.stringify(appearance));
    w.eval(fs.readFileSync(path.join(ROOT, 'public', 'v2-boot.js'), 'utf8'));
    return w.document.documentElement.dataset.rich;
  };
  assert.equal(boot({ preset: 'pine', rich: true }), 'pine');
  assert.equal(boot({ preset: 'pine' }), undefined, 'a theme saved before this looks as it did');
  assert.equal(boot({ preset: 'slate', rich: true }), undefined);
  assert.equal(boot({ preset: 'pine', rich: true, custom: { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' } }), undefined);
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('Settings: the switch shows for the three only, starts off, saves, and own colours and described changes work on top', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/appearance', handler: () => json({}, 404) }, async (d) => {
    const root = d.w.document.documentElement;
    d.w.localStorage.setItem('noevia.v2.appearance', JSON.stringify({ preset: 'cobalt', trueBlack: true }));
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    let state; let setMod;
    const Host = () => { const [mod, set] = d.React.useState(null); setMod = set; state = useTheme(mod); return d.React.createElement(SettingsPage, { themeState: state, layoutState: useLayout(), onResetUi() {} }); };
    await d.mount(d.React.createElement(Host));
    await d.settle(80);
    const sw = () => d.q('[data-testid="settings-rich"]');
    const tile = (id) => d.q(`.swatch i[data-preset="${id}"]`).parentElement;
    const mod = (m) => d.act(async () => { setMod(m); });
    assert.equal(sw().getAttribute('aria-checked'), 'false');
    assert.match(sw().getAttribute('aria-label'), /^Richer colou?rs$/);
    assert.equal(root.dataset.rich, undefined, 'a theme saved before this looks as it did');
    await d.click(sw());
    assert.equal(root.dataset.rich, 'cobalt');
    assert.equal(root.dataset.oled, 'on');
    assert.equal(JSON.parse(d.w.localStorage.getItem('noevia.v2.appearance')).rich, true);
    await d.click(tile('pine'));
    assert.equal(root.dataset.rich, 'pine', 'the choice goes along to the next of the three');
    await d.click(tile('slate'));
    assert.equal(root.dataset.rich, undefined);
    assert.equal(sw(), null, 'a theme without richer colours has no switch');
    await d.click(tile('terracotta'));
    assert.equal(root.dataset.rich, 'terracotta');
    await mod({ accent: '#00aaff' });
    assert.equal(root.dataset.rich, 'terracotta', 'another accent leaves the page and cards');
    assert.equal(root.style.getPropertyValue('--accent'), '#00aaff');
    assert.equal(root.style.getPropertyValue('--send-glow'), 'transparent', 'and takes the glow, which was the theme\'s colour');
    await mod(null);
    assert.equal(root.style.getPropertyValue('--send-glow'), '');
    await d.act(async () => { state.setAppearance({ ...state.appearance, custom: { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' } }); });
    assert.equal(root.dataset.rich, undefined, 'own colours are only their own');
    assert.equal(root.style.getPropertyValue('--text'), '#eeeeee');
    assert.equal(sw(), null);
    await d.act(async () => { state.setAppearance({ ...state.appearance, custom: null }); });
    assert.equal(root.dataset.rich, 'terracotta');
    await d.click(sw());
    assert.equal(root.dataset.rich, undefined, 'and off again');
  });
});
