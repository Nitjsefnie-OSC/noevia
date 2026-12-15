'use strict';
// L38 F8: the saved tool choices Node reads from account-preferences.json (Rust writes them).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { read, MAX_IDS } = require('./account-tools.cjs');

function dirWith(t, content) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-acct-tools-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  if (content !== undefined) fs.writeFileSync(path.join(dir, 'account-preferences.json'), typeof content === 'string' ? content : JSON.stringify(content));
  return dir;
}

test('no file, a damaged file or no `tools` key is the default', (t) => {
  const none = { personal: [], off: [] };
  assert.deepEqual(read(dirWith(t)), none);
  assert.deepEqual(read(dirWith(t, '{not json')), none);
  assert.deepEqual(read(dirWith(t, { language: 'en' })), none);
  assert.deepEqual(read(dirWith(t, { tools: ['diary'] })), none);
});

test('saved ids are read; malformed, repeated and surplus ids are dropped', (t) => {
  const many = Array.from({ length: MAX_IDS + 5 }, (_, i) => `box-${i}`);
  const got = read(dirWith(t, { tools: { personal: ['diary', 'diary', 'Bad Id', 7, '', 'x'.repeat(65), 'nextcloud-files'], off: many } }));
  assert.deepEqual(got.personal, ['diary', 'nextcloud-files']);
  assert.equal(got.off.length, MAX_IDS);
});
