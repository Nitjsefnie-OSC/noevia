'use strict';
// noevia#4496: src/shared/i18n/en-GB.ts is in the first load of every page, the sign-in page included. It once held the whole classic
// client's text (1,441 strings, 90 KB) while the app used a quarter of it. It holds what the app asks for and nothing else: a string nobody
// asks for fails here, and so does one that is asked for by a built key (`tool.label.${name}`) and is missing.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { I18N, LOCALES } = require('./i18n-catalogue.cjs');

const SRC = path.join(__dirname, '../../src');
function files(dir, out = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) { if (e.name !== 'i18n') files(p, out); } else if (/\.tsx?$/.test(e.name)) out.push(p);
  }
  return out;
}
const read = (f) => fs.readFileSync(f, 'utf8');
const keysOf = (locale) => [...read(path.join(I18N, `${locale}.ts`)).matchAll(/^\s*['"]([\w.-]+)['"]:/gm)].map((m) => m[1]);
const shared = files(path.join(SRC, 'shared')).map(read).join('\n');
// The v2 screens have a catalogue of their own with some of the same key names, so only their calls of the shared translator count.
const calls = files(path.join(SRC, 'v2')).map(read).filter((s) => /shared\/i18n'/.test(s))
  .flatMap((s) => [...s.matchAll(/(?:sharedT|classicT)\(\s*'([^']+)'/g)].map((m) => m[1]));

// Keys built from an id. Each prefix has to be written somewhere in src/shared, or it is no reason to keep a string.
const BUILT = ['tool.label.', 'toolbox.label.', 'toolbox.desc.', 'projects.view.reason.', 'projects.view.note.', 'composer.upload.stage.', 'chat.route.name.', 'chat.effort.value.', 'chat.statusId.', 'code.harness.'];

test('the first-load text holds only strings the app asks for', () => {
  for (const prefix of BUILT) assert.ok(shared.includes(`\`${prefix}\${`), `${prefix}\${...} is still built in src/shared`);
  const asked = (key) => BUILT.some((p) => key.startsWith(p)) || calls.includes(key)
    || [key, key.replace(/\.(one|other)$/, '')].some((k) => shared.includes(`'${k}'`) || shared.includes(`"${k}"`));
  const keys = keysOf('en-GB');
  assert.ok(keys.length > 300, `${keys.length} strings read`);
  const dead = keys.filter((k) => !asked(k));
  assert.deepEqual(dead, [], `${dead.length} strings nobody asks for: ${dead.slice(0, 10).join(', ')}`);
});

test('every id the app builds a key from has its text, in every language', () => {
  const ids = (file, name) => {
    const m = read(path.join(SRC, 'shared', file)).match(new RegExp(`${name}[^=]*= (?:new Set\\()?\\[([^\\]]+)\\]`));
    assert.ok(m, `${name} in ${file}`);
    return [...m[1].matchAll(/'([^']+)'/g)].map((x) => x[1]);
  };
  const need = [
    ...ids('toolbox-copy.ts', 'TOOLBOX_LABEL_IDS').map((id) => `toolbox.label.${id}`),
    ...ids('toolbox-copy.ts', 'TOOLBOX_DESCRIPTION_IDS').map((id) => `toolbox.desc.${id}`),
    ...ids('source-status.ts', 'REASON_IDS').map((id) => `projects.view.reason.${id}`),
    ...ids('chat-labels.ts', 'ROUTES').map((id) => `chat.route.name.${id}`),
  ];
  for (const locale of LOCALES) {
    const have = new Set(keysOf(locale));
    assert.deepEqual(need.filter((k) => !have.has(k)), [], locale);
    assert.deepEqual(keysOf('en-GB').filter((k) => !have.has(k)), [], `${locale} has every string English has`);
  }
});
