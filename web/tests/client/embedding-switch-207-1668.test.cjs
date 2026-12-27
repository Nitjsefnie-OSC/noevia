'use strict';
// #1668 review: pure outcome helpers for Diary half states (pending / failed / notConfigured)
// and locale message presence. (POST /api/embedding helpers were removed so web/src is read-only.)
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');

function load() {
  const exports = {};
  const code = ts.transpileModule(fs.readFileSync(path.join(__dirname, '../../src/shared/models/assignments.ts'), 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  vm.runInNewContext(code, { exports, require: () => ({ apiFetch: async () => { throw new Error('unexpected fetch'); } }), Error, JSON });
  return exports;
}

test('diaryHalf and finished classify pending, failed, notConfigured, and ok accurately', () => {
  const m = load();
  assert.equal(m.diaryHalf(undefined), 'none');
  assert.equal(m.diaryHalf({ code: 'notConfigured', error: 'The Diary sidecar is not configured.' }), 'none');
  assert.equal(m.diaryHalf({ code: 'notReady', error: 'Not ready' }), 'pending');
  assert.equal(m.diaryHalf({ error: 'HTTP 500' }), 'failed');
  assert.equal(m.diaryHalf({}), 'ok');

  assert.equal(m.finished([{ diary: 'ok' }, { diary: 'pending' }]), 'diaryPending');
  assert.equal(m.finished([{ diary: 'pending' }, { diary: 'failed' }]), 'diaryFailed');
  assert.equal(m.finished([{ diary: 'ok' }, { diary: 'none' }]), 'done');
});

test('every locale has the Diary pending and failed messages', () => {
  const dir = path.join(__dirname, '../../src/shared/i18n/models');
  const locales = ['de-DE', 'en-GB', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'].map((l) => `${l}.ts`);
  assert.equal(locales.length, 9);
  for (const f of locales) {
    const text = fs.readFileSync(path.join(dir, f), 'utf8');
    for (const key of ['mm.assign.diaryPending', 'mm.assign.diaryFailed']) {
      const line = text.split('\n').find((l) => l.includes(`'${key}'`));
      assert.ok(line && line.includes('{model}'), `${f} ${key}`);
    }
  }
});
