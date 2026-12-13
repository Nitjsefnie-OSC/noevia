'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const MODEL_PATH = path.resolve(__dirname, '../../src/v2/shell/mods-model.ts');
const LAYOUT_MODEL_PATH = path.resolve(__dirname, '../../src/v2/shell/layout-model.ts');
const THEME_PATH = path.resolve(__dirname, '../../src/v2/shell/theme.ts');
const SEARCH_PATH = path.resolve(__dirname, '../../src/v2/lib/settings-search.ts');
const ENTRY_PATH = path.resolve(__dirname, '../../src/v2/lib/entry-routes.ts');
const MODS_PANE_PATH = path.resolve(__dirname, '../../src/v2/shell/ModsPane.tsx');
const APP_SHELL_PATH = path.resolve(__dirname, '../../src/v2/shell/AppShell.tsx');

const model = () => require(MODEL_PATH);

test('parseThemeModJson accepts valid full and partial declarative theme mods', () => {
  const { parseThemeModJson } = model();
  const full = parseThemeModJson(JSON.stringify({
    name: '  Ocean Slate  ',
    version: '1.2.0',
    theme: {
      bg: '#0B1220',
      surface: '#121B2E',
      text: '#EDF2FF',
      accent: '#5B8DEF',
      radius: 'soft',
      fontUi: 'geometric',
      fontDisplay: 'editorial',
      fontMono: 'system',
    },
  }));
  assert.equal(full.ok, true);
  assert.equal(full.mod.name, 'Ocean Slate');
  assert.equal(full.mod.version, '1.2.0');
  assert.equal(full.mod.enabled, true);
  assert.deepEqual(full.mod.theme, {
    bg: '#0b1220',
    surface: '#121b2e',
    text: '#edf2ff',
    accent: '#5b8def',
    radius: 'soft',
    fontUi: 'geometric',
    fontDisplay: 'editorial',
    fontMono: 'system',
  });

  const partial = parseThemeModJson(JSON.stringify({
    name: 'Sharp Accent',
    version: '0.1-beta',
    theme: { accent: '#44AA88', radius: 'sharp' },
  }));
  assert.equal(partial.ok, true);
  assert.deepEqual(partial.mod.theme, { accent: '#44aa88', radius: 'sharp' });
});

test('parseThemeModJson refuses unknown top-level and theme keys', () => {
  const { parseThemeModJson } = model();

  for (const extra of ['panes', 'status', 'hooks', 'commands', 'approvals', 'diary', 'css', 'script']) {
    const res = parseThemeModJson(JSON.stringify({
      name: 'Bad',
      version: '1.0.0',
      theme: { radius: 'soft' },
      [extra]: true,
    }));
    assert.equal(res.ok, false, `top-level key ${extra} must be refused`);
    assert.equal(res.error, 'keys');
    assert.ok(res.badKeys.includes(extra));
  }

  const protoRes = parseThemeModJson('{"name":"Bad","version":"1.0.0","__proto__":{"polluted":true},"theme":{"radius":"soft"}}');
  assert.equal(protoRes.ok, false);
  assert.equal(protoRes.error, 'keys');

  for (const badToken of ['--bg', 'background', 'zIndex', 'content', 'filter', 'backdropFilter', 'elevated', 'border']) {
    const res = parseThemeModJson(JSON.stringify({
      name: 'Bad token',
      version: '1.0.0',
      theme: { [badToken]: '#112233' },
    }));
    assert.equal(res.ok, false, `theme key ${badToken} must be refused`);
    assert.equal(res.error, 'keys');
    assert.ok(res.badKeys.includes(badToken));
  }
});

test('parseThemeModJson refuses CSS injection, URLs, and invalid token types', () => {
  const { parseThemeModJson } = model();

  const hostileValues = [
    'url(https://evil.example/x.css)',
    'URL("data:image/svg+xml,<svg/>")',
    '@import url(https://evil.example/a.css)',
    'expression(alert(1))',
    '#112233; background: url(http://evil.example)',
    'javascript:alert(1)',
    'var(--danger)',
    '#112233 } body { display:none',
  ];
  for (const val of hostileValues) {
    const res = parseThemeModJson(JSON.stringify({
      name: 'Hostile',
      version: '1.0.0',
      theme: { accent: val },
    }));
    assert.equal(res.ok, false, `hostile value ${val} must be refused`);
    assert.equal(res.error, 'unsafe', `hostile value ${val} should report unsafe`);
  }

  const badTypes = [
    { accent: '#fff' },
    { accent: '#11223344' },
    { accent: 'rgb(10, 20, 30)' },
    { accent: 'red' },
    { bg: 123456 },
    { radius: 'pill' },
    { fontUi: 'comic-sans' },
    { fontDisplay: 'papyrus' },
    { fontMono: 'courier' },
  ];
  for (const theme of badTypes) {
    const res = parseThemeModJson(JSON.stringify({ name: 'Bad val', version: '1.0.0', theme }));
    assert.equal(res.ok, false, `bad theme ${JSON.stringify(theme)} must be refused`);
    assert.equal(res.error, 'value');
  }

  assert.equal(parseThemeModJson(JSON.stringify({ name: 'Empty', version: '1.0.0', theme: {} })).error, 'empty');
  assert.equal(parseThemeModJson('not json').error, 'invalid');
  assert.equal(parseThemeModJson('[]').error, 'invalid');
  assert.equal(parseThemeModJson(JSON.stringify({ name: 'A', version: '1.0; @import', theme: { radius: 'soft' } })).ok, false);
  assert.equal(parseThemeModJson(JSON.stringify({ name: 'url(https://evil.example)', version: '1.0.0', theme: { radius: 'soft' } })).error, 'unsafe');
  assert.equal(parseThemeModJson('{' + ' '.repeat(20000) + '}').error, 'size');
});

test('mod lifecycle: upsert, toggle, remove, merge overrides, and tampered storage hardening', () => {
  const { parseThemeModJson, upsertMod, toggleMod, removeMod, resolveThemeModOverrides, normalizeInstalledMods } = model();

  const a = parseThemeModJson(JSON.stringify({ name: 'Nord', version: '1.0.0', theme: { accent: '#88c0d0', radius: 'sharp' } }));
  const b = parseThemeModJson(JSON.stringify({ name: 'Mono', version: '1.0.0', theme: { radius: 'soft', fontMono: 'system' } }));
  assert.equal(a.ok && b.ok, true);

  let list = upsertMod([], a.mod);
  list = upsertMod(list, b.mod);
  assert.equal(list.length, 2);
  assert.deepEqual(resolveThemeModOverrides(list), { accent: '#88c0d0', radius: 'soft', fontMono: 'system' });

  // Turning off second mod restores first mod radius
  list = toggleMod(list, list[1].id, false);
  assert.deepEqual(resolveThemeModOverrides(list), { accent: '#88c0d0', radius: 'sharp' });

  // Turning off all mods returns null (exact base theme restored)
  list = toggleMod(list, list[0].id, false);
  assert.equal(resolveThemeModOverrides(list), null);

  // Upsert by same name (case-insensitive) updates in place and enables
  const a2 = parseThemeModJson(JSON.stringify({ name: 'nord', version: '1.1.0', theme: { accent: '#5e81ac' } }));
  assert.equal(a2.ok, true);
  list = upsertMod(list, a2.mod);
  assert.equal(list.length, 2);
  assert.equal(list[0].version, '1.1.0');
  assert.equal(list[0].enabled, true);
  assert.deepEqual(resolveThemeModOverrides(list), { accent: '#5e81ac' });

  // Remove
  list = removeMod(list, list[0].id);
  assert.equal(list.length, 1);
  assert.equal(resolveThemeModOverrides(list), null);

  // Tampered storage entries are dropped
  const cleaned = normalizeInstalledMods([
    null,
    { id: 'bad1', name: 'Bad', version: '1.0.0', enabled: true, theme: { accent: 'url(http://evil.example)' } },
    { id: 'bad2', name: 'Bad2', version: '1.0.0', enabled: true, theme: { unknown: '#112233' } },
    { id: 'ok1', name: 'Good', version: '1.0.0', enabled: false, theme: { fontUi: 'technical' } },
  ]);
  assert.equal(cleaned.length, 1);
  assert.equal(cleaned[0].name, 'Good');
  assert.equal(cleaned[0].enabled, false);
});

test('mods allowlists match theme.ts lists, Reset UI clears mods, and Settings wires Mods cleanly', () => {
  const { MOD_RADII, MOD_UI_FONTS, MOD_DISPLAY_FONTS, MOD_MONO_FONTS } = model();
  const themeSrc = fs.readFileSync(THEME_PATH, 'utf8');
  for (const id of MOD_RADII) assert.ok(themeSrc.includes(`id: '${id}'`), `radius ${id} in theme.ts`);
  for (const id of MOD_UI_FONTS) assert.ok(themeSrc.includes(`id: '${id}'`), `fontUi ${id} in theme.ts`);
  for (const id of MOD_DISPLAY_FONTS) assert.ok(themeSrc.includes(`id: '${id}'`), `fontDisplay ${id} in theme.ts`);
  for (const id of MOD_MONO_FONTS) assert.ok(themeSrc.includes(`id: '${id}'`), `fontMono ${id} in theme.ts`);

  const { RESET_PREF_KEYS, clearUiPrefs } = require(LAYOUT_MODEL_PATH);
  assert.ok(RESET_PREF_KEYS.includes('mods'), 'RESET_PREF_KEYS must include mods');
  const removed = [];
  clearUiPrefs({ removeItem: (k) => removed.push(k) });
  assert.ok(removed.includes('noevia.v2.mods'), 'clearUiPrefs must remove noevia.v2.mods');

  const searchSrc = fs.readFileSync(SEARCH_PATH, 'utf8');
  assert.ok(searchSrc.includes("'Mods'"), 'SETTINGS_PAGE_LIST must include Mods');
  const entrySrc = fs.readFileSync(ENTRY_PATH, 'utf8');
  assert.ok(entrySrc.includes("mods: 'Mods'"), 'SETTINGS_PAGES must map mods -> Mods');

  const paneSrc = fs.readFileSync(MODS_PANE_PATH, 'utf8');
  assert.ok(paneSrc.includes('data-mods-import-input'));
  assert.ok(!paneSrc.includes('data-mods-pane'), 'no pane mod controls yet');
  assert.ok(!paneSrc.includes('data-mods-status'), 'no status-line mod controls yet');

  const shellSrc = fs.readFileSync(APP_SHELL_PATH, 'utf8');
  assert.ok(shellSrc.includes('useMods'));
  assert.ok(shellSrc.includes('clearMods'));
});
