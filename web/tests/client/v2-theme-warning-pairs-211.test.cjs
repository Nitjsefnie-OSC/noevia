'use strict';
// #211: the Theme Studio warning (contrastIssues in src/v2/shell/theme.ts) must look at the muted-text pairs the app really paints, not only muted text
// on the page: text-fg-muted on the card, on the --field wash (chips, outline badges, tonal inputs) and on --elevated, and the default role chip
// (Badge variant "default": text-fg on the --selected wash). The ten presets must stay warning-free on every pair.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { rootVars, resolve, over, contrastOf } = require('./css-color-eval.cjs');
const { startServer } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
let server;
let theme;
test.before(async () => { server = await startServer(); theme = await server.ssrLoadModule('/src/v2/shell/theme.ts'); });
test.after(async () => { await server.close(); });

const labels = (c) => theme.contrastIssues(c).map((i) => i.label);
const hexOf = ({ rgb }) => '#' + rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('');

test('muted text 3.9:1 on the card (fine on the page) now warns, naming the pair', () => {
  const c = { bg: '#101010', surface: '#3a3a3a', text: '#bdbdbd', accent: '#d97a8b' };
  const vars = rootVars({ mode: 'dark', custom: true, inline: { '--bg': c.bg, '--surface': c.surface, '--text': c.text, '--accent': c.accent } });
  const real = contrastOf(resolve('var(--text-muted)', vars), resolve('var(--surface)', vars));
  assert.ok(real > 3.5 && real < 4.5, `the real muted-on-card ratio is ${real.toFixed(2)}:1`);
  const found = theme.contrastIssues(c);
  assert.ok(found.some((i) => i.label === 'Muted text on surface' && i.ratio < 4.5), 'muted text on the card is reported');
  assert.ok(!labels(c).includes('Muted text'), 'muted text on the page alone was fine, which is why it used to pass');
});

test('muted text on the field wash under 4.5:1 warns', () => {
  const c = { bg: '#101010', surface: '#383838', text: '#d0d0d0', accent: '#d97a8b' };
  assert.ok(!labels(c).includes('Muted text on surface'), 'on the card alone it is fine');
  assert.ok(labels(c).includes('Muted text on chip'), 'on the chip wash it is not');
});

test('the default role chip text under 4.5:1 on its selected wash warns', () => {
  const c = { bg: '#101010', surface: '#444444', text: '#c0c0c0', accent: '#d97a8b' };
  const vars = rootVars({ mode: 'dark', custom: true, inline: { '--bg': c.bg, '--surface': c.surface, '--text': c.text, '--accent': c.accent } });
  const wash = over(resolve('var(--selected)', vars), resolve('var(--surface)', vars));
  assert.ok(contrastOf(resolve('var(--text)', vars), wash) < 4.5, 'the real role chip is under 4.5:1');
  assert.ok(labels(c).includes('Role chip text'));
});

test('a readable palette produces no warning', () => {
  assert.deepEqual(labels({ bg: '#101010', surface: '#1b1b1a', text: '#f0efec', accent: '#d97a8b' }), []);
  assert.deepEqual(labels({ bg: '#fbfaf6', surface: '#f3f2ec', text: '#1a1a18', accent: '#8a2a3a' }), []);
});

test('the ten presets (dark and light), read from tokens.css as the browser resolves them, produce no warning on any pair', () => {
  const src = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8');
  const list = src.slice(src.indexOf('export const PRESETS'), src.indexOf('] as const;', src.indexOf('export const PRESETS')));
  const ids = [...list.matchAll(/id: '([a-z]+)'/g)].map((m) => m[1]);
  assert.equal(ids.length, 10);
  for (const mode of ['dark', 'light']) {
    for (const preset of ids) {
      const vars = rootVars({ mode, preset });
      const c = Object.fromEntries(['bg', 'surface', 'text', 'accent'].map((k) => [k, hexOf(resolve(`var(--${k})`, vars))]));
      assert.deepEqual(theme.contrastIssues(c).map((i) => `${i.label} ${i.ratio.toFixed(2)}`), [], `${mode}/${preset}`);
    }
  }
});

test('every new label is translated in all nine locales (names shown by the warning)', () => {
  const keys = ['mutedOnSurface', 'mutedOnChip', 'mutedOnRaised', 'roleChip'];
  const dir = path.join(V2, 'i18n', 'settings');
  const files = fs.readdirSync(dir).filter((f) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(f) && f !== 'en-US.ts');
  assert.equal(files.length, 9, 'nine locale files; en-US only overrides spellings and inherits en-GB');
  for (const f of files) for (const k of keys) assert.match(fs.readFileSync(path.join(dir, f), 'utf8'), new RegExp(`"settings\\.contrast\\.name\\.${k}": "[^"]+"`), `${f} ${k}`);
  const dialog = fs.readFileSync(path.join(V2, 'shell', 'AppearancePage.tsx'), 'utf8');
  for (const label of ['Muted text on surface', 'Muted text on chip', 'Muted text on raised card', 'Role chip text']) assert.ok(dialog.includes(`'${label}'`), label);
});
