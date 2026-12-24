'use strict';
// Settings > Appearance: his five groups and nothing beside them, one open at a time, what is chosen now on the right. No control of the old page is lost.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const world = (hash = '#/settings/appearance') => ({ role: 'admin', hash, handler: () => json({}, 404) });
async function open(d, appearance = {}, { mods = [], width = 390 } = {}) {
  d.w.localStorage.setItem('noevia.v2.theme', JSON.stringify('dark')); d.w.localStorage.setItem('noevia.v2.appearance', JSON.stringify(appearance)); d.w.localStorage.setItem('noevia.v2.mods', JSON.stringify(mods));
  Object.defineProperty(d.w.HTMLElement.prototype, 'clientWidth', { configurable: true, get() { return width; } });
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx'); const { useTheme } = await d.ssr('/src/v2/shell/theme.ts'); const { useLayout } = await d.ssr('/src/v2/shell/layout.ts'); const { useMods } = await d.ssr('/src/v2/shell/mods.ts');
  let resets = 0;
  await d.mount(d.React.createElement(() => { const modsState = useMods(); return d.React.createElement(SettingsPage, { themeState: useTheme(modsState.activeThemeOverrides), layoutState: useLayout(), modsState, onResetUi() { resets++; } }); })); await d.settle(80);
  const row = (g) => d.q(`[data-ap="${g}"] h3 button`);
  return { row, tap: (g) => d.click(row(g)), openNow: () => d.qa('[data-ap]').filter((s) => !s.querySelector('.ap-panel').hidden).map((s) => s.dataset.ap), value: (g) => d.q(`[data-ap-value="${g}"]`).textContent, look: () => JSON.parse(d.w.localStorage.getItem('noevia.v2.appearance')), root: d.w.document.documentElement, resets: () => resets };
}

test('five groups in his order, Themes open at the start, one open at a time, and what is chosen now stands on the right', async () => {
  await withDom(server, world(), async (d) => {
    const p = await open(d, { preset: 'cobalt', font: 'classic' });
    assert.deepEqual(d.qa('.ap-name').map((x) => x.textContent), ['Themes', d.q('[data-ap="colors"] .ap-name').textContent, 'Fonts', 'Shape', 'Transparency']);
    assert.match(d.q('[data-ap="colors"] .ap-name').textContent, /^Colou?rs$/);
    assert.deepEqual(['themes', 'colors', 'fonts', 'shape', 'transparency'].map(p.value), ['Cobalt', 'From the theme', 'Classic', 'Default', 'A little']);
    assert.deepEqual(p.openNow(), ['themes']);
    await p.tap('shape'); assert.deepEqual(p.openNow(), ['shape']); assert.equal(p.row('shape').getAttribute('aria-expanded'), 'true'); assert.equal(p.row('themes').getAttribute('aria-expanded'), 'false');
    await p.tap('shape'); assert.deepEqual(p.openNow(), [], 'all closed');
    for (const g of ['themes', 'fonts']) assert.ok(d.w.document.getElementById(p.row(g).getAttribute('aria-controls')), g);
  });
  await withDom(server, world(), async (d) => { const p = await open(d, {}, { width: 640 }); await p.tap('themes'); assert.deepEqual(p.openNow(), ['themes'], 'beside the list something is always open'); });
});

test('nothing is lost: every control of the old page has its new place', async () => {
  await withDom(server, world(), async (d) => {
    const p = await open(d); const inside = (g, q) => d.qa(`[data-ap="${g}"] ${q}`).length;
    assert.equal(inside('themes', '[data-theme-choice]'), 3); assert.equal(inside('themes', 'button.swatch'), 10);
    assert.equal(inside('colors', '[data-testid="settings-true-black"]'), 1); assert.equal(inside('colors', 'input[type="color"]'), 4); assert.equal(inside('colors', 'input[aria-label$="hex value"]'), 4); assert.equal(inside('colors', '[data-restore-defaults]'), 1);
    assert.equal(inside('fonts', '[role="radio"]'), 4); assert.equal(inside('shape', '[role="radio"]'), 3); assert.equal(inside('transparency', '[role="radio"]'), 3);
    assert.equal(d.qa('[data-ap]').length, 5); assert.equal(d.qa('[data-appearance-page] [role="switch"]').length, 1, 'reduce motion is in General only'); void p;
  });
  assert.match(fs.readFileSync(path.join(V2, 'shell', 'MorePanes.tsx'), 'utf8'), /settings\.motion\.title/);
  await withDom(server, world('#/settings/layout'), async (d) => { await open(d); assert.ok(d.q('[role="radiogroup"][aria-label="Screen layout"]'), 'Screen layout is in Layout'); });
});

test('shape and transparency save, show and take effect; "off" and "more" are more than a name', async () => {
  await withDom(server, world(), async (d) => {
    const p = await open(d);
    await d.click(d.qa('[data-ap="shape"] [role="radio"]').find((b) => /Sharp/.test(b.textContent))); assert.equal(p.root.dataset.radius, 'sharp'); assert.equal(p.value('shape'), 'Sharp');
    const t = (k) => d.click(d.q(`[data-transparency-choice="${k}"]`));
    assert.equal(p.root.dataset.transparency, undefined);
    await t('off'); assert.deepEqual([p.root.dataset.transparency, p.root.dataset.ambient, p.value('transparency')], ['off', 'off', 'Off']);
    await t('more'); assert.deepEqual([p.root.dataset.transparency, p.root.dataset.ambient, p.value('transparency')], ['more', 'vivid', 'More']);
    await t('little'); assert.deepEqual([p.root.dataset.transparency, p.root.dataset.ambient, p.look().glass], [undefined, 'subtle', 'little']);
  });
  await withDom(server, world(), async (d) => { const p = await open(d, { ambient: 'off' }); assert.equal(p.root.dataset.ambient, 'off'); assert.equal(p.root.dataset.transparency, undefined, 'a glow somebody had switched off stays off, and the glass stays'); assert.equal(p.value('transparency'), 'Your mix'); assert.equal(d.q('[data-transparency-choice][aria-checked="true"]'), null); });
});

test('Transparency says so when the device decides', async () => {
  await withDom(server, world(), async (d) => {
    const real = d.w.matchMedia; d.w.matchMedia = (q) => ({ matches: /reduced-transparency/.test(q), media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} });
    try { const p = await open(d); assert.equal(p.value('transparency'), 'Off, as on this device'); assert.ok(d.q('[data-glass-note]')); } finally { d.w.matchMedia = real; }
  });
  await withDom(server, world(), async (d) => { d.w.document.documentElement.dataset.glass = 'solid'; const p = await open(d); assert.equal(p.value('transparency'), 'Off on this device'); delete d.w.document.documentElement.dataset.glass; });
});

test('Colors: own colours, their check and the way back; a change that sets them is named; Restore asks first', async () => {
  await withDom(server, world(), async (d) => {
    const p = await open(d, { preset: 'pine', trueBlack: false, custom: { bg: '#101010', surface: '#1b1b1b', text: '#f0f0f0', accent: '#d97a8b' } });
    await d.setValue(d.qa('[data-ap="colors"] input[aria-label$="hex value"]')[0], '#182030'); await d.settle(40);
    assert.equal(p.look().custom.bg, '#182030'); assert.equal(p.value('colors'), 'Your own'); assert.ok(d.q('[data-ap="colors"] [role="status"]'));
    await d.click(d.q('[data-colors-back]')); assert.equal(p.value('colors'), 'From the theme'); assert.equal(p.look().custom, null); assert.equal(d.q('[data-colors-back]'), null);
    await d.click(d.q('[data-restore-defaults]')); assert.ok(d.w.document.querySelector('[role="alertdialog"]')); assert.equal(p.resets(), 0);
  });
  await withDom(server, world(), async (d) => { const p = await open(d, {}, { mods: [{ id: 'm', name: 'Warm evenings', version: '1.0.0', enabled: true, theme: { accent: '#ffaa55' } }] }); assert.equal(p.value('colors'), '“Warm evenings”'); });
});

test('every theme\'s little picture is drawn from that theme\'s own tokens, on black where the page is black; the long name is there for a screen reader', async () => {
  await withDom(server, world(), async (d) => {
    await open(d);
    for (const b of d.qa('button.swatch')) { const i = b.querySelector('i'); assert.equal(i.dataset.theme, 'dark'); assert.equal(i.dataset.black, 'true'); assert.ok(b.getAttribute('aria-label').length > b.textContent.trim().length, b.textContent); assert.equal(i.getAttribute('style'), null); }
  });
  const css = fs.readFileSync(path.join(V2, 'shell', 'appearance.css'), 'utf8'); assert.doesNotMatch(css, /#[0-9a-f]{3,8}\b|rgb\(/i);
});

test('on a phone the page is his five groups and nothing beside them; Layout and Mods are rows of the list with pages of their own', async () => {
  const phone = (d) => { d.w.matchMedia = (q) => ({ matches: /max-width:\s*767px/.test(q), media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }); };
  const sections = (d) => d.qa('[data-settings-section]').map((x) => x.dataset.settingsSection);
  await withDom(server, world(), async (d) => { phone(d); await open(d); assert.equal(d.qa('[data-ap]').length, 5); assert.deepEqual(sections(d), ['appearance']); assert.equal(d.q('h1').textContent, 'Appearance'); });
  await withDom(server, world('#/settings'), async (d) => {
    phone(d); await open(d);
    const rows = d.qa('.snav-list button').map((b) => b.dataset.settingsPageBtn ?? b.dataset.settingsGroupBtn); const at = rows.indexOf('appearance');
    assert.deepEqual(rows.slice(at, at + 3), ['appearance', 'layout', 'mods']); assert.equal(rows.length, 8);
    await d.click(d.q('[data-settings-page-btn="mods"]')); await d.settle(80);
    assert.deepEqual(sections(d), ['mods']); assert.equal(d.q('h1').textContent, 'Mods'); assert.equal(d.q('[data-appearance-page]'), null);
  });
  // Every address there has been leads to the page.
  for (const [hash, want] of [['#/settings/layout', 'layout'], ['#/settings/appearance#layout', 'layout'], ['#/settings/advanced', 'layout'], ['#/settings/mods', 'mods'], ['#/settings/appearance#mods', 'mods']]) {
    await withDom(server, world(hash), async (d) => { phone(d); await open(d); await d.settle(80); assert.deepEqual(sections(d), [want], hash); });
  }
  await withDom(server, world('#/settings'), async (d) => {
    phone(d); await open(d); await d.setValue(d.q('[data-settings-search]'), 'sidebar'); await d.settle(60);
    assert.ok(d.q('[data-settings-page-btn="layout"]'), 'the search finds Layout'); assert.equal(d.q('[data-settings-group-btn="appearance"]'), null, 'and does not send to Appearance for it');
    await d.click(d.q('[data-settings-page-btn="layout"]')); await d.settle(80); assert.deepEqual(sections(d), ['layout']);
  });
});

test('nine languages', () => {
  const dir = path.join(V2, 'i18n', 'settings'); const files = fs.readdirSync(dir).filter((f) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(f) && f !== 'en-US.ts'); assert.equal(files.length, 9);
  const en = [...fs.readFileSync(path.join(dir, 'en-GB.ts'), 'utf8').matchAll(/"(settings\.(?:ap|glass|preset\.short)\.\w+)"/g)].map((m) => m[1]); assert.ok(en.length >= 24);
  for (const f of files) { const s = fs.readFileSync(path.join(dir, f), 'utf8'); for (const k of en) assert.ok(s.includes(`"${k}": "`), `${f} ${k}`); }
});
