'use strict';
// Ten themes, ten looks: any two differ at a glance, also on true black, everything on them can be read, and nothing that asks, warns or stops takes a colour from
// them. And what is chosen last wins: a theme picked over a change of one's own (a mod) shows, and Undo brings the change back.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { rootVars, resolve, over, contrastOf } = require('./css-color-eval.cjs');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const TEN = ['burgundy', 'cobalt', 'terracotta', 'pine', 'slate', 'violet', 'espresso', 'rose', 'graphite', 'matcha'];
const THEMES = [['dark', true], ['dark', false], ['light', false]];
function lab({ rgb }) {
  const [R, G, B] = rgb.map((c) => { const x = c / 255; return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; });
  const l = Math.cbrt(0.4122214708 * R + 0.5363325363 * G + 0.0514459929 * B); const m = Math.cbrt(0.2119034982 * R + 0.6806995451 * G + 0.1073969566 * B); const s = Math.cbrt(0.0883024619 * R + 0.2817188376 * G + 0.6299787005 * B);
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
}
const apart = (a, b) => { const [x, y] = [lab(a), lab(b)]; return Math.hypot(...x.map((v, i) => v - y[i])); };

test('any two themes differ at a glance: in the card, the line, the person\'s own message and the accent, dark, true black and light; the page of true black is #000000', () => {
  const close = [];
  for (const [mode, oled] of THEMES) {
    const look = Object.fromEntries(TEN.map((preset) => { const v = rootVars({ mode, oled, preset }); return [preset, Object.fromEntries(['bg', 'surface', 'border', 'bubble', 'accent'].map((k) => [k, resolve(`var(--${k})`, v)]))]; }));
    if (oled) for (const p of TEN) assert.deepEqual(look[p].bg.rgb, [0, 0, 0], p);
    for (let i = 0; i < 10; i++) for (let j = i + 1; j < 10; j++) {
      const [a, b] = [look[TEN[i]], look[TEN[j]]]; const d = { card: apart(a.surface, b.surface), line: apart(a.border, b.border), message: apart(a.bubble, b.bubble), accent: apart(a.accent, b.accent) };
      if (d.card < 0.018 || d.line < 0.034 || d.message < 0.034 || d.accent < 0.07 || d.card + d.line + d.message + d.accent < 0.22) close.push(`${mode}${oled ? ' black' : ''} ${TEN[i]}/${TEN[j]} ${JSON.stringify(d)}`);
    }
  }
  assert.deepEqual(close, []);
});

test('Graphite has no colour at all, the other nine do', () => {
  for (const [mode, oled] of THEMES) for (const preset of TEN) {
    const v = rootVars({ mode, oled, preset }); const [, a, b] = lab(resolve('var(--surface)', v)); const chroma = Math.hypot(a, b);
    assert.ok(preset === 'graphite' ? chroma < 0.002 : chroma > 0.011, `${mode} ${preset} ${chroma.toFixed(4)}`);
  }
});

test('Espresso and Terracotta stay away from the amber of an approval: accent and light', () => {
  const block = (sel) => css.slice(css.indexOf(`\n${sel} {`)).match(/\{([^}]*)\}/)[1];
  for (const [mode, sel] of [['dark', '.nv-approval'], ['light', '[data-theme="light"] .nv-approval']]) {
    const amber = Object.fromEntries([...block(sel).matchAll(/--(accent|approval-edge): (#\w+)/g)].map((m) => [m[1], resolve(m[2], {})]));
    for (const preset of ['espresso', 'terracotta']) {
      const v = rootVars({ mode, preset });
      for (const [k, c] of Object.entries(amber)) assert.ok(apart(resolve('var(--accent)', v), c) >= 0.05, `${mode} ${preset} accent to ${k}`);
      const light = css.match(new RegExp(`\\[data-preset="${preset}"\\] \\{ --send-light: (#\\w+)`))[1];
      assert.ok(apart(resolve(light, {}), resolve('#e0921e', {})) >= 0.07, `${preset} light`);
    }
  }
});

test('every text and signal colour is 4.5:1 on every surface and row of every theme, in light, dark and true black', () => {
  const low = []; let measured = 0;
  for (const [mode, oled] of THEMES) for (const preset of TEN) {
    const vars = rootVars({ mode, oled, preset }); const name = `${oled ? 'true black' : mode}/${preset}`;
    const need = (role, where, ground, floor = 4.5) => { measured++; const got = contrastOf(resolve(`var(--${role})`, vars), ground); if (got < floor) low.push(`${name}: --${role} on ${where} ${got.toFixed(2)}:1`); };
    for (const where of ['bg', 'surface', 'elevated']) {
      const ground = resolve(`var(--${where})`, vars);
      for (const role of ['text', 'text-muted', 'text-subtle', 'accent', 'warning', 'danger', 'success']) need(role, where, ground);
      for (const wash of ['field', 'field-hover', 'hover', 'selected']) for (const role of ['text', 'text-muted', ...(where !== 'elevated' && /hover$|selected/.test(wash) && wash !== 'field-hover' ? ['text-subtle'] : [])]) need(role, `${wash} over ${where}`, over(resolve(`var(--${wash})`, vars), ground));
    }
    need('text', 'the own message', resolve('var(--bubble)', vars));
    need('border-strong', 'bg', resolve('var(--bg)', vars), 3);
    need('accent-fg', 'accent', resolve('var(--accent)', vars));
    need('warning', 'warn-soft', resolve('var(--warn-soft)', vars));
    if (mode === 'dark') need('warning', 'its own tint', over({ ...resolve('var(--warning)', vars), alpha: 0.15 }, resolve('var(--elevated)', vars)));
  }
  assert.deepEqual(low, []); assert.ok(measured > 1200, `${measured} pairs`);
});

test('no theme sets a warning, danger or success colour, touches the approval card, or changes Stop', () => {
  const blocks = [...css.matchAll(/\n(\[data-theme="(?:dark|light)"\](?:\[data-preset="[a-z]+"\]|:not\(\[data-preset\]\):not\(\[data-custom\]\), \[data-theme="(?:dark|light)"\]\[data-preset="burgundy"\])) \{([^{}]*)\}/g)];
  assert.equal(blocks.length, 20, 'ten themes, dark and light');
  for (const [, sel, body] of blocks) assert.doesNotMatch(body, /--(warning|danger|success|approval-\w+)\s*:/, sel);
  assert.match(css, /\.composer \.send\.stop\.stop \{ background-color: color-mix\(in oklab, var\(--text\) 11%, transparent\); \}/);
  assert.doesNotMatch(css, /data-rich/); assert.doesNotMatch(fs.readFileSync(path.join(V2, 'shell', 'AppearancePage.tsx'), 'utf8'), /settings-rich/);
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const mod = (name, theme, more = {}) => ({ id: `m-${name}`, name, version: '1.0.0', enabled: true, theme, ...more });
async function open(d, mods, appearance = {}, theme = 'dark') {
  d.w.localStorage.setItem('noevia.v2.theme', JSON.stringify(theme));
  d.w.localStorage.setItem('noevia.v2.appearance', JSON.stringify(appearance));
  const { MODS_STORAGE_KEY } = await d.ssr('/src/v2/shell/mods-model.ts');
  const key = `noevia.v2.${MODS_STORAGE_KEY}`;
  d.w.localStorage.setItem(key, JSON.stringify(mods));
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx'); const { useTheme } = await d.ssr('/src/v2/shell/theme.ts'); const { useLayout } = await d.ssr('/src/v2/shell/layout.ts'); const { useMods } = await d.ssr('/src/v2/shell/mods.ts');
  let themeState; const Host = () => { const modsState = useMods(); themeState = useTheme(modsState.activeThemeOverrides); return d.React.createElement(SettingsPage, { themeState, layoutState: useLayout(), modsState, onResetUi() {} }); };
  await d.mount(d.React.createElement(Host)); await d.settle(80);
  const root = d.w.document.documentElement; const inline = (k) => root.style.getPropertyValue(`--${k}`);
  return { root, inline, set: (part) => themeState.setAppearance({ ...themeState.appearance, ...part }), stored: () => JSON.parse(d.w.localStorage.getItem(key)), look: () => JSON.parse(d.w.localStorage.getItem('noevia.v2.appearance')), tile: (id) => d.q(`.swatch i[data-preset="${id}"]`).parentElement, line: () => d.q('[data-theme-mod]'), undo: () => d.q('[data-theme-mod-undo]') };
}
const world = { role: 'admin', hash: '#/settings/appearance', handler: () => json({}, 404) };

test('a change that sets the accent: it says so, and picking any theme shows that theme; the change keeps its corners, and Undo brings all of it back', async () => {
  await withDom(server, world, async (d) => {
    const p = await open(d, [mod('Sea', { accent: '#00aaff', radius: 'soft' })], { preset: 'slate' });
    assert.equal(p.inline('accent'), '#00aaff');
    assert.match(p.line().textContent, /Your change “Sea” sets the colou?rs\./);
    assert.equal(d.qa('.swatch[data-shown]').length, 0, 'no theme is what is on screen');
    await d.click(p.tile('pine'));
    assert.equal(p.root.dataset.preset, 'pine'); assert.equal(p.inline('accent'), '', 'the theme\'s own accent');
    assert.equal(p.root.dataset.radius, 'soft', 'the rest of the change goes on');
    assert.equal(p.stored().length, 1); assert.equal(p.stored()[0].enabled, true); assert.equal(p.stored()[0].theme.accent, '#00aaff', 'nothing is deleted');
    assert.match(p.line().textContent, /The colou?rs of “Sea” are off\./);
    for (const id of TEN) { await d.click(p.tile(id)); assert.equal(p.root.dataset.preset ?? 'burgundy', id); assert.equal(p.inline('accent'), '', id); }
    await d.click(p.undo());
    assert.equal(p.inline('accent'), '#00aaff'); assert.equal(p.look().preset, 'slate'); assert.equal(p.stored()[0].colorsOff, undefined);
  });
});

test('a change that sets the page: a theme, Light and one\'s own colours each win over it; the theme that is already chosen too', async () => {
  const PAPER = mod('Paper', { bg: '#faf8f4', surface: '#f0ece3', text: '#1f1d1a', accent: '#8c2d4a', fontUi: 'technical' });
  const clean = (p) => { for (const k of ['bg', 'surface', 'text', 'accent']) assert.equal(p.inline(k), '', k); };
  await withDom(server, world, async (d) => {
    const p = await open(d, [PAPER], { preset: 'cobalt' });
    assert.equal(p.root.dataset.theme, 'light'); assert.equal(p.root.dataset.custom, 'on');
    await d.click(p.tile('cobalt'));
    clean(p); assert.deepEqual([p.root.dataset.theme, p.root.dataset.preset, p.root.dataset.oled, p.root.dataset.custom], ['dark', 'cobalt', 'on', undefined]);
    assert.equal(p.root.dataset.fontUi, 'technical');
  });
  await withDom(server, world, async (d) => {
    const p = await open(d, [mod('Night', { bg: '#101020', text: '#ffffff' })], { preset: 'pine' });
    await d.click(d.q('[data-theme-choice="light"]'));
    clean(p); assert.deepEqual([p.root.dataset.theme, p.root.dataset.preset], ['light', 'pine']);
    await d.click(p.undo()); assert.equal(p.inline('bg'), '#101020'); assert.equal(p.root.dataset.theme, 'dark');
  });
  await withDom(server, world, async (d) => {
    const p = await open(d, [mod('Sea', { accent: '#00aaff' })], { custom: { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' }, trueBlack: false });
    const hex = d.w.document.querySelectorAll('input[aria-label$="hex value"]');
    await d.setValue(hex[3], '#33aa55'); await d.settle(40);
    assert.equal(p.inline('accent'), '#33aa55', 'the colour just picked');
  });
});

test('Undo never throws away colours made after the pick: it only switches the change\'s colours on again', async () => {
  await withDom(server, world, async (d) => {
    const p = await open(d, [mod('Sea', { accent: '#00aaff' })], { preset: 'slate', trueBlack: false });
    await d.click(p.tile('pine'));
    const mine = { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' };
    await d.act(async () => { p.set({ custom: mine }); });
    assert.equal(p.inline('text'), '#eeeeee');
    await d.click(p.undo());
    assert.deepEqual(p.look().custom, mine, 'his colours are still there'); assert.equal(p.look().preset, 'pine');
    assert.equal(p.stored()[0].colorsOff, undefined); assert.equal(p.inline('accent'), '#00aaff', 'and the change sets its own again');
  });
  await withDom(server, world, async (d) => { // colours he had before the pick come back
    const had = { bg: '#101010', surface: '#1b1b1b', text: '#f0f0f0', accent: '#d97a8b' };
    const p = await open(d, [mod('Sea', { accent: '#00aaff' })], { preset: 'slate', custom: had, trueBlack: false });
    await d.click(p.tile('pine')); assert.equal(p.look().custom, null);
    await d.click(p.undo()); assert.deepEqual(p.look().custom, had);
  });
});

test('a theme\'s little picture has that theme\'s colours, Burgundy\'s too, whatever theme the page has', () => {
  for (const mode of ['dark', 'light']) for (const preset of TEN) {
    const re = new RegExp(`\\n[^{}]*\\[data-theme="${mode}"\\]\\[data-preset="${preset}"\\] \\{([^{}]*)\\}`); const m = css.match(re); assert.ok(m, `${mode} ${preset}: a block for any element with these two attributes`);
    assert.equal(m[1].match(/--accent: (#\w+)/)[1], rootVars({ mode, preset })['--accent'], `${mode} ${preset}`);
  }
});

test('two changes set colours: Light switches off the one that sets the page, the other goes on, and Undo is there and gives back everything, own colours included', async () => {
  const had = { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' };
  await withDom(server, world, async (d) => {
    const p = await open(d, [mod('Night', { bg: '#101020', text: '#ffffff' }), mod('Sea', { accent: '#00aaff' })], { custom: had, trueBlack: false });
    await d.click(d.q('[data-theme-choice="light"]'));
    assert.equal(p.root.dataset.theme, 'light'); assert.equal(p.inline('accent'), '#00aaff'); assert.equal(p.look().custom, null);
    assert.deepEqual(d.qa('[data-theme-mod]').map((x) => x.dataset.themeMod), ['on', 'off'], 'both are said'); assert.ok(p.undo());
    await d.click(p.undo());
    assert.deepEqual(p.look().custom, had); assert.equal(p.stored().length, 2); assert.ok(p.stored().every((m) => !m.colorsOff)); assert.equal(p.inline('bg'), '#101020'); assert.equal(p.root.dataset.theme, 'dark');
  });
});

for (const [choice, mode] of [['light', 'light'], ['dark', 'dark'], ['system', 'dark']]) test(`own colours are never gone without a way back: ${choice}, with no change, with one that sets the page, and with two`, async () => {
  const had = { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' }; const NIGHT = mod('Night', { bg: '#101020', text: '#ffffff' }); const SEA = mod('Sea', { accent: '#00aaff' });
  for (const mods of [[], [SEA], [NIGHT], [NIGHT, SEA]]) await withDom(server, world, async (d) => {
    const at = `${choice}, ${mods.map((m) => m.name).join(' and ') || 'none'}`;
    const p = await open(d, mods, { custom: had, trueBlack: false, preset: 'pine' }, choice === 'light' ? 'dark' : 'light');
    await d.click(d.q(`[data-theme-choice="${choice}"]`));
    assert.equal(p.look().custom, null, at); assert.equal(p.root.dataset.theme, mode, at); assert.ok(d.q('[data-own-off]'), `${at}: it is said`); assert.ok(p.undo(), `${at}: and there is Undo`);
    assert.equal(d.qa('[data-theme-mod="on"]').length, mods.includes(SEA) ? 1 : 0, at);
    await d.click(p.undo()); assert.deepEqual(p.look().custom, had, at); assert.ok(p.stored().every((m) => !m.colorsOff), at); assert.equal(p.undo(), null, at);
  });
});

test('own colours come back after several picks too, and after "Back to the theme"; colours made since are not touched', async () => {
  const had = { bg: '#202030', surface: '#2a2a3a', text: '#eeeeee', accent: '#aa3344' };
  await withDom(server, world, async (d) => {
    const p = await open(d, [], { custom: had, trueBlack: false, preset: 'pine' });
    await d.click(p.tile('rose')); await d.click(p.tile('slate')); await d.click(d.q('[data-theme-choice="light"]'));
    await d.click(p.undo()); assert.deepEqual(p.look().custom, had); assert.equal(p.look().preset, 'pine');
    await d.click(d.q('[data-colors-back]')); assert.equal(p.look().custom, null); await d.click(d.q('[data-ap-undo="colors"]')); assert.deepEqual(p.look().custom, had);
  });
  await withDom(server, world, async (d) => { // put away, new ones made, put away again: the newest come back
    const p = await open(d, [], { custom: had, trueBlack: false }); const newer = { ...had, accent: '#33aa55' };
    await d.click(d.q('[data-theme-choice="light"]')); await d.act(async () => { p.set({ custom: newer }); }); assert.equal(p.undo(), null, 'nothing is off now');
    await d.click(d.q('[data-theme-choice="dark"]')); await d.click(p.undo()); assert.deepEqual(p.look().custom, newer);
  });
});

for (const [way, press] of [['Light', '[data-theme-choice="light"]'], ['Dark', '[data-theme-choice="dark"]'], ['System', '[data-theme-choice="system"]'], ['another theme', null], ['"Back to the theme"', '[data-colors-back]']])
  test(`a change that is off keeps its Undo when own colours were made since and then left: by ${way}`, async () => {
    const own = { bg: '#203040', surface: '#2a3a4a', text: '#eeeeee', accent: '#33aa55' };
    await withDom(server, world, async (d) => {
      const p = await open(d, [mod('Night', { bg: '#101020', text: '#ffffff' })], { preset: 'pine', trueBlack: false });
      await d.click(p.tile('rose')); assert.ok(p.stored()[0].colorsOff, 'the pick switched it off');
      await d.act(async () => { p.set({ custom: own }); }); assert.ok(p.undo(), 'still there with own colours');
      await d.click(press ? d.q(press) : p.tile('slate')); assert.equal(p.look().custom, null);
      assert.match(d.q('[data-theme-mod="off"]').textContent, /Night/, 'it is still said'); assert.ok(d.q('[data-own-off]'), 'and the own colours too');
      await d.click(p.undo()); assert.ok(p.stored().every((m) => !m.colorsOff), 'its colours are on again'); assert.deepEqual(p.look().custom, own, 'and the own ones are back'); assert.equal(p.undo(), null);
    });
  });

test('holding a theme and Compare show what they say while a change sets the colours', async () => {
  await withDom(server, world, async (d) => {
    const p = await open(d, [mod('Sea', { accent: '#00aaff' })], { preset: 'slate' });
    const fire = (el, type) => d.act(async () => { el.dispatchEvent(new d.w.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, clientX: 5, clientY: 5 })); });
    await fire(p.tile('pine'), 'pointerdown'); await d.settle(420);
    assert.equal(p.root.dataset.preset, 'pine'); assert.equal(p.inline('accent'), '', 'the held theme, not the change');
    await fire(p.tile('pine'), 'pointerup'); await d.settle(20);
    assert.equal(p.inline('accent'), '#00aaff', 'and back');
    await d.settle(120); await d.click(p.tile('rose'));
    const compare = d.q('[data-theme-compare] button'); await d.click(compare);
    assert.equal(p.root.dataset.preset, 'slate'); assert.equal(p.inline('accent'), '#00aaff', 'what was there before, the change included');
    await d.click(d.q('[data-theme-compare] button')); assert.equal(p.root.dataset.preset, 'rose'); assert.equal(p.inline('accent'), '');
  });
});

test('the choice lasts: after a reload the colours stay off; Mods says so and gives them back; switching the mod off and on does too', async () => {
  await withDom(server, world, async (d) => {
    const p = await open(d, [mod('Sea', { accent: '#00aaff', radius: 'soft' }, { colorsOff: true })], { preset: 'pine' });
    assert.equal(p.inline('accent'), ''); assert.equal(p.root.dataset.radius, 'soft'); assert.equal(p.line(), null, 'nothing sets the colours but the theme');
    const { ModsPane } = await d.ssr('/src/v2/shell/ModsPane.tsx'); const { useMods } = await d.ssr('/src/v2/shell/mods.ts');
    const Host = () => { const modsState = useMods(); d.last = modsState; return d.React.createElement(ModsPane, { modsState }); };
    await d.mount(d.React.createElement(Host));
    assert.match(d.q('[data-mods-colors-off]').textContent, /A theme sets the colou?rs now\./);
    await d.click(d.q('[data-mods-colors-on]'));
    assert.equal(d.last.activeThemeOverrides.accent, '#00aaff'); assert.equal(d.q('[data-mods-colors-off]'), null);
  });
  const { toggleMod, setModColors, coloringMods, normalizeInstalledMods } = await server.ssrLoadModule('/src/v2/shell/mods-model.ts');
  const off = setModColors([mod('Sea', { accent: '#00aaff' })], ['m-Sea'], false);
  assert.equal(coloringMods(off).length, 0); assert.equal(normalizeInstalledMods(off)[0].colorsOff, true);
  const again = toggleMod(toggleMod(off, 'm-Sea'), 'm-Sea'); assert.equal(again[0].colorsOff, undefined); assert.equal(coloringMods(again).length, 1);
});

test('a stored "richer colors" choice is ignored, and nine languages have the new lines', async () => {
  await withDom(server, world, async (d) => { const p = await open(d, [], { preset: 'pine', rich: true }); assert.equal(p.root.dataset.rich, undefined); assert.equal(d.q('[data-testid="settings-rich"]'), null); });
  const dir = path.join(V2, 'i18n', 'settings'); const files = fs.readdirSync(dir).filter((f) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(f) && f !== 'en-US.ts'); assert.equal(files.length, 9);
  for (const f of files) { const s = fs.readFileSync(path.join(dir, f), 'utf8'); for (const k of ['theme.modSets', 'theme.modOff']) assert.match(s, new RegExp(`"settings\\.${k.replace('.', '\\.')}": "[^"]*\\{name\\}[^"]*"`), `${f} ${k}`); for (const k of ['mods.colorsOff', 'mods.colorsOn']) assert.match(s, new RegExp(`"settings\\.${k.replace('.', '\\.')}": "[^"]+"`), `${f} ${k}`); }
});
