'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const { sealer, checkTokenFile } = require('./gdrive-seal.cjs');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const KEY = Buffer.alloc(32, 9);
const s = sealer(KEY);
const goodText = () => s.seal({ refresh_token: 'r', n: 1 });
const rawOf = (text) => Buffer.from(text, 'base64');

test('a sealed object opens with the same key and round-trips', () => {
  assert.deepEqual(s.open(goodText()), { refresh_token: 'r', n: 1 });
  assert.deepEqual(s.open(goodText() + '\n'), { refresh_token: 'r', n: 1 });
});

test('empty, blank and non-string input is refused explicitly', () => {
  for (const bad of ['', '   ', '\n', undefined, null, 5, {}]) {
    assert.throws(() => s.open(bad), /empty/, String(bad));
  }
});

test('text that is not base64 is refused explicitly', () => {
  for (const bad of ['!!!!', 'not base64 at all', 'abcd=efg', 'ab==cd', '====', '\u00e9\u00e9\u00e9\u00e9']) {
    assert.throws(() => s.open(bad), /not base64/, JSON.stringify(bad));
  }
});

test('a decoded envelope shorter than 28 bytes (iv 12 + tag 16) is refused for every length 1..27', () => {
  for (let n = 1; n < 28; n++) {
    assert.throws(() => s.open(crypto.randomBytes(n).toString('base64')), /shorter than iv and tag/, `length ${n}`);
  }
  const raw = rawOf(goodText());
  assert.throws(() => s.open(raw.subarray(0, 27).toString('base64')), /shorter than iv and tag/);
});

test('a valid envelope cut to a short tag is refused, not opened on a truncated tag', () => {
  const raw = rawOf(goodText());
  // iv + 8-byte tag prefix + body: only the explicit length check keeps this from a truncated-tag decrypt
  const cut = Buffer.concat([raw.subarray(0, 12), raw.subarray(12, 20)]);
  assert.throws(() => s.open(cut.toString('base64')), /shorter than iv and tag/);
});

test('a 28-byte envelope with a wrong tag fails authentication', () => {
  assert.throws(() => s.open(Buffer.alloc(28).toString('base64')), /authenticate|auth/i);
});

test('a tampered iv, tag or body fails authentication', () => {
  const raw = rawOf(goodText());
  for (const at of [0, 12, 28, raw.length - 1]) {
    const bad = Buffer.from(raw);
    bad[at] ^= 0x80;
    assert.throws(() => s.open(bad.toString('base64')), /authenticate|auth/i, `byte ${at}`);
  }
});

test('an envelope sealed under another key is refused', () => {
  const other = sealer(Buffer.alloc(32, 1)).seal({ a: 1 });
  assert.throws(() => s.open(other), /authenticate|auth/i);
});

test('checkTokenFile reports empty, current and rejects a malformed file with the fixed message', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gseal-'));
  try {
    const f = path.join(dir, 't');
    fs.writeFileSync(f, '  \n');
    assert.equal(checkTokenFile(f, KEY), 'empty');
    fs.writeFileSync(f, goodText());
    assert.equal(checkTokenFile(f, KEY), 'current');
    for (const bad of ['!!!!', crypto.randomBytes(20).toString('base64')]) {
      fs.writeFileSync(f, bad);
      assert.throws(() => checkTokenFile(f, KEY), /not sealed under the current key/);
    }
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});
