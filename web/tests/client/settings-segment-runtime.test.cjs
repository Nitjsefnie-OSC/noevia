'use strict';
// Runtime lookup for the shared Settings segment (review blocker on 7b8e055): its strings only resolve once
// src/shared/i18n/settings/index.ts has run. The v2 Settings dialog carries its own words in the v2 settings area
// (src/v2/i18n/settings), which the dialog registers itself.
// This loads the real core and segment modules from source, with a small module resolver so that
// index.ts's relative imports reach the same core instance, and asserts the lookup at runtime.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');

const I18N = path.join(__dirname, '../../src/shared/i18n');
const KEY = 'webAddress.removeNamed';
const PARAM = 'origin';

function loadFresh(file, registry) {
  if (registry.has(file)) return registry.get(file).exports;
  const code = ts.transpileModule(fs.readFileSync(file, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const record = { exports: {} };
  registry.set(file, record);
  const resolve = (spec) => {
    const base = path.resolve(path.dirname(file), spec);
    for (const candidate of [`${base}.ts`, path.join(base, 'index.ts')]) if (fs.existsSync(candidate)) return candidate;
    throw new Error(`cannot resolve ${spec} from ${file}`);
  };
  vm.runInNewContext(code, {
    exports: record.exports,
    require: (spec) => (spec.startsWith('.') ? loadFresh(resolve(spec), registry) : {}),
  });
  return record.exports;
}

test('a settings string does not resolve at runtime until the settings segment is registered', () => {
  const english = loadFresh(path.join(I18N, 'settings/en-GB.ts'), new Map()).EN_GB_SETTINGS[KEY];
  assert.ok(english && english.includes(`{${PARAM}}`), 'English source text for the key exists');

  const without = loadFresh(path.join(I18N, 'core.ts'), new Map());
  assert.equal(without.translate('en-GB', KEY, { [PARAM]: 'x' }), KEY, 'unregistered: falls back to the raw key');

  const registry = new Map();
  const core = loadFresh(path.join(I18N, 'core.ts'), registry);
  loadFresh(path.join(I18N, 'settings/index.ts'), registry);
  assert.equal(core.translate('en-GB', KEY, { [PARAM]: 'x' }), english.replace(`{${PARAM}}`, 'x'), 'registered: English text');
});

test('the v2 Settings dialog registers its own settings area, so its words load with the dialog', () => {
  const dialog = fs.readFileSync(path.join(__dirname, '../../src/v2/shell/SettingsPage.tsx'), 'utf8');
  assert.match(dialog, /^import '\.\.\/i18n\/settings';$/m);
});
