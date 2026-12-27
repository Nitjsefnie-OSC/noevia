'use strict';
// The servers let a browser keep a file directly in /v2-assets/ for good when its name holds a hash (core/server/static-files.cjs, the Rust server's
// static_files.rs). What public/ puts there is copied under its own name, so it has to be in a folder.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

test('public/v2-assets holds folders only: a file with a plain name never sits beside the hashed ones', () => {
  const entries = fs.readdirSync(path.join(__dirname, '..', '..', 'public', 'v2-assets'), { withFileTypes: true }).filter((e) => e.name !== '.DS_Store');
  assert.ok(entries.length > 0);
  assert.deepEqual(entries.filter((e) => !e.isDirectory()).map((e) => e.name), []);
});
