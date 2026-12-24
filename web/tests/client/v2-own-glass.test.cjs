'use strict';
// Appearance, after the review: Transparency is true under one's own colours, nothing made by hand is lost by one tap, and a search leads to the right group.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { rootVars, resolve, over, contrastOf } = require('./css-color-eval.cjs');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const decls = (body) => Object.fromEntries([...body.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
const GLASS = decls(css.match(/\n\.nv-glass \{([^}]*)\}/)[1]);
const MORE = decls(css.match(/:root\[data-transparency="more"\]\[data-own-glass\] \.nv-glass, [^{]*\{([^}]*)\}/)[1]);
const hex = (c) => `#${c.rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PICKS = [['#202030', '#2a2a3a', '#eeeeee', '#aa3344'], ['#101010', '#1b1b1b', '#f0f0f0', '#d97a8b'], ['#f4ecd8', '#eadfc2', '#5b4636', '#8b5a2b'], ['#faf8f4', '#f0ece3', '#1f1d1a', '#8c2d4a'], ['#002b36', '#073642', '#839496', '#b58900'],
  ['#808080', '#777777', '#ffffff', '#ff00ff'], ['#101010', '#181818', '#bdbdbd', '#33cc66'], ['#ffffff', '#f3f3f3', '#000000', '#3366ff'], ['#1e0050', '#2a0080', '#ffee00', '#00ffff'], ['#202020', '#222222', '#2a2a2a', '#303030'], ['#f0f0f0', '#ededed', '#e6e6e6', '#e0e0e0']];
test('the glass under one\'s own colours: every word 4.5:1 over the worst page there can be, or no harder to read than on solid ground; clearer with More; solid where nothing would show through', async () => {
  const { customRootState } = await server.ssrLoadModule('/src/v2/shell/theme.ts'); const { ownGlassStrength, CLEAREST, STILL_GLASS } = await server.ssrLoadModule('/src/v2/lib/own-glass.ts');
  let works = 0; let solid = 0;
  for (const [bg, surface, text, accent] of PICKS) for (const trueBlack of [false, true]) {
    const c = { bg, surface, text, accent }; const state = customRootState(c, trueBlack); const vars = rootVars({ mode: state.mode, oled: state.oled, custom: true, inline: state.vars }); const dark = state.mode === 'dark';
    const drawn = { ...c, bg: hex(resolve('var(--bg)', vars)) }; const signals = Object.fromEntries(['danger', 'warning', 'success'].map((k) => [k, hex(resolve(`var(--${k})`, vars))]));
    const got = {};
    for (const choice of ['little', 'more']) {
      const s = ownGlassStrength(drawn, dark, choice, signals); got[choice] = s;
      if (s === null) { solid++; continue; }
      works++; assert.ok(s >= CLEAREST[choice][dark ? 'dark' : 'light'] && s <= STILL_GLASS);
      const outer = { ...vars }; for (const k of ['danger', 'warning', 'success']) outer[`--${k}-lift`] = hex(resolve(`var(--${k}-lift)`, vars));
      const base = hex(resolve('var(--glass-base)', vars)); const inside = { ...outer, ...GLASS, ...(choice === 'more' ? MORE : {}), '--glass-base': base };
      const page = over(resolve('var(--glass-scrim)', vars), { rgb: dark ? [255, 255, 255] : [0, 0, 0], alpha: 1 }); const glass = over(resolve(`color-mix(in oklab, ${base} ${s}%, transparent)`, {}), page);
      for (const role of ['--text', '--text-muted', '--text-subtle', '--danger', '--warning', '--success']) {
        const word = resolve(`var(${role})`, inside); const need = Math.min(4.5, contrastOf(word, resolve(base, {})) - 0.12); const is = contrastOf(word, glass);
        assert.ok(is >= need, `${JSON.stringify(c)} black ${trueBlack} ${choice} ${s}%: ${role} ${is.toFixed(2)}:1, needs ${need.toFixed(2)}`);
      }
    }
    if (got.little !== null && got.more !== null) assert.ok(got.more <= got.little, JSON.stringify(got));
  }
  assert.ok(works >= 20, `${works} work`); void solid;
  const { ownGlassStrength: f } = await server.ssrLoadModule('/src/v2/lib/own-glass.ts');
  assert.equal(f({ bg: '#002b36', surface: '#073642', text: '#839496', accent: '#b58900' }, true, 'little', { danger: '#f07b6e', warning: '#e0b25c', success: '#6cc08b' }), null, 'pale words on a mid-dark page: only solid will do');
});

test('the stylesheet: glass with own colours only when it was worked out, and never where less transparency is asked for', () => {
  assert.match(css, /:root\[data-custom\]\[data-own-glass\]:not\(\[data-glass="solid"\]\) \.nv-glass \{\s*background: color-mix\(in oklab, var\(--glass-base\) var\(--glass-strength\), transparent\);/);
  assert.match(css, /@media \(prefers-reduced-transparency: reduce\) \{ :root:root\[data-custom\]\[data-own-glass\][^{]*\.nv-glass \{ background: var\(--glass-base\); -webkit-backdrop-filter: none; backdrop-filter: none; \}/);
  assert.match(css, /:root:root:root\[data-custom\]\[data-transparency="off"\] \.nv-glass, [^{]*\{ background: var\(--glass-base\)/);
});

const world = (hash = '#/settings/appearance') => ({ role: 'admin', hash, handler: () => json({}, 404) });
async function open(d, appearance = {}, mods = []) {
  d.w.localStorage.setItem('noevia.v2.theme', JSON.stringify('dark')); d.w.localStorage.setItem('noevia.v2.appearance', JSON.stringify(appearance)); d.w.localStorage.setItem('noevia.v2.mods', JSON.stringify(mods));
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx'); const { useTheme } = await d.ssr('/src/v2/shell/theme.ts'); const { useLayout } = await d.ssr('/src/v2/shell/layout.ts'); const { useMods } = await d.ssr('/src/v2/shell/mods.ts');
  await d.mount(d.React.createElement(() => { const modsState = useMods(); return d.React.createElement(SettingsPage, { themeState: useTheme(modsState.activeThemeOverrides), layoutState: useLayout(), modsState, onResetUi() {} }); })); await d.settle(80);
  const root = d.w.document.documentElement;
  return { root, value: (g) => d.q(`[data-ap-value="${g}"]`).textContent, look: () => JSON.parse(d.w.localStorage.getItem('noevia.v2.appearance')), openNow: () => d.qa('[data-ap]').filter((s) => !s.querySelector('.ap-panel').hidden).map((s) => s.dataset.ap), strength: () => root.style.getPropertyValue('--glass-strength') };
}
const GOOD = { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' }; const PALE = { bg: '#002b36', surface: '#073642', text: '#839496', accent: '#b58900' };
const mod = (name, theme) => ({ id: `m-${name}`, name, version: '1.0.0', enabled: true, theme });

test('Transparency says what is so: it works with own colours that allow it, and says "Off with your own colors" where they do not', async () => {
  await withDom(server, world(), async (d) => {
    const p = await open(d, { custom: GOOD, trueBlack: false });
    assert.equal(p.root.dataset.ownGlass, 'on'); assert.match(p.strength(), /^\d+%$/); assert.equal(p.value('transparency'), 'A little');
    const little = parseInt(p.strength(), 10); await d.click(d.q('[data-transparency-choice="more"]')); assert.ok(parseInt(p.strength(), 10) < little); assert.equal(p.value('transparency'), 'More');
    await d.click(d.q('[data-colors-back]')); assert.equal(p.strength(), '', 'a theme has its own measured strength'); assert.equal(p.root.dataset.ownGlass, undefined);
  });
  await withDom(server, world(), async (d) => {
    const p = await open(d, { custom: PALE, trueBlack: false });
    assert.equal(p.root.dataset.ownGlass, undefined); assert.match(p.value('transparency'), /^Off with your own colou?rs$/); assert.ok(d.q('[data-glass-note]')); assert.ok(d.qa('.glass-mini').every((i) => i.dataset.t === 'off'), 'and the pictures are solid');
    await d.click(d.q('[data-transparency-choice="off"]')); assert.equal(p.value('transparency'), 'Off'); assert.equal(d.q('[data-glass-note]'), null);
  });
  await withDom(server, world(), async (d) => { const p = await open(d, { preset: 'pine' }, [mod('Pale', { bg: PALE.bg, surface: PALE.surface, text: PALE.text })]); assert.match(p.value('transparency'), /^Off with your own/, 'a change that sets the page counts as well'); });
});

test('"Your mix" stays: after a set is picked it can be chosen again, and Undo brings it back; an old glow too', async () => {
  await withDom(server, world(), async (d) => {
    const p = await open(d, { fontUi: 'geometric', fontMono: 'system' }); const roles = () => [p.root.dataset.fontUi, p.root.dataset.fontMono]; const pick = (f) => d.click(d.q(`[data-font-set="${f}"]`));
    assert.equal(d.q('[data-ap-undo="fonts"]'), null);
    await pick('suse'); assert.deepEqual(roles(), ['suse', 'suse']); assert.ok(d.q('[data-font-set="mix"]'), 'still there');
    await d.click(d.q('[data-ap-undo="fonts"]')); assert.deepEqual(roles(), ['geometric', 'system']); assert.equal(p.value('fonts'), 'Your mix'); assert.equal(d.q('[data-ap-undo="fonts"]'), null);
    await pick('onest'); await pick('mix'); assert.deepEqual(roles(), ['geometric', 'system']);
  });
  await withDom(server, world(), async (d) => { await open(d, { font: 'soft' }); assert.equal(d.q('[data-font-set="mix"]'), null, 'nobody is offered a mix they never made'); });
  await withDom(server, world(), async (d) => {
    const p = await open(d, { ambient: 'off' }); assert.equal(p.value('transparency'), 'Your mix');
    await d.click(d.q('[data-transparency-choice="more"]')); await d.click(d.q('[data-ap-undo="transparency"]')); assert.deepEqual([p.look().ambient, p.look().glass], ['off', 'little']); assert.equal(p.value('transparency'), 'Your mix');
  });
});

test('Fonts and Shape name the change that sets them', async () => {
  await withDom(server, world(), async (d) => { const p = await open(d, {}, [mod('Tech', { fontUi: 'technical', radius: 'sharp' })]); assert.equal(p.value('fonts'), '“Tech”'); assert.equal(p.value('shape'), '“Tech”'); assert.equal(p.value('colors'), 'From the theme'); });
});

test('the search finds each by its words, in nine languages, and opens the group it is about', async () => {
  const s = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  const pages = s.SETTINGS_GROUPS.flatMap((g) => g.pages); const label = (p) => p;
  const EN = { animation: 'General', motion: 'General', blur: 'Appearance', glass: 'Appearance', frosted: 'Appearance', kodchasan: 'Appearance', onest: 'Appearance', inter: 'Appearance', corners: 'Appearance', rounded: 'Appearance' };
  for (const [q, page] of Object.entries(EN)) assert.ok(s.searchSettingsPages(pages, q, label).some((m) => m.page === page), `${q} leads to ${page}`);
  for (const [q, g] of Object.entries({ blur: 'transparency', glass: 'transparency', glow: 'transparency', suse: 'fonts', typography: 'fonts', corners: 'shape', oled: 'colors', accent: 'colors', matcha: 'themes', dark: 'themes', bla: 'colors', appearance: null })) assert.equal(s.appearanceGroupFor(q), g, q);
  const WORDS = { 'de-DE': ['Animation', 'Unschärfe', 'Schriftart', 'Ecken', 'Farbe'], 'es-ES': ['animación', 'desenfoque', 'letra', 'esquinas', 'color'], 'fr-FR': ['animation', 'flou', 'police', 'coins', 'couleur'], 'it-IT': ['animazione', 'sfocatura', 'carattere', 'angoli', 'colore'], 'nb-NO': ['animasjon', 'uskarp', 'skrift', 'hjørner', 'farge'], 'nl-NL': ['animatie', 'matglas', 'lettertype', 'hoeken', 'kleur'], 'pt-BR': ['animação', 'desfoque', 'letra', 'cantos', 'cor'], 'sv-SE': ['animation', 'oskärpa', 'typsnitt', 'hörn', 'färg'], 'en-GB': ['moving', 'see-through', 'lettering', 'roundness', 'colours'] };
  const groups = ['transparency', 'fonts', 'shape', 'colors'];
  for (const [l, [motion, ...rest]] of Object.entries(WORDS)) {
    const file = fs.readFileSync(path.join(V2, 'i18n', 'settings', `${l}.ts`), 'utf8'); const w = (k) => file.match(new RegExp(`"settings\\.words\\.${k}": "([^"]+)"`))[1]; const local = Object.fromEntries(s.APPEARANCE_GROUPS.map((g) => [g, w(g)]));
    const kw = s.withLocalWords(s.SETTINGS_KEYWORDS, { Appearance: Object.values(local).join(' '), General: w('motion') });
    assert.ok(s.searchSettingsPages(pages, motion, label, kw).some((m) => m.page === 'General'), `${l} ${motion}`);
    rest.forEach((q, i) => { assert.ok(s.searchSettingsPages(pages, q, label, kw).some((m) => m.page === 'Appearance'), `${l} ${q}`); assert.equal(s.appearanceGroupFor(q, local), groups[i], `${l} ${q}`); });
  }
  await withDom(server, world('#/settings/general'), async (d) => {
    const p = await open(d); await d.setValue(d.q('[data-settings-search]'), 'corners'); await d.settle(60);
    await d.click(d.q('[data-settings-page-btn="appearance"]')); await d.settle(100); assert.deepEqual(p.openNow(), ['shape']);
  });
});
