'use strict';
const srcPath = require('./src-path.cjs');
// #1526: the sensitivity card names the 'health' flag (a health or diagnosis pre-rule from the core's
// routing-modes.cjs). The flag is part of the RouteFlag type.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const read = (rel) => fs.readFileSync(srcPath(rel), 'utf8');

test('the route flag type includes health beside card and iban', () => {
  assert.match(read('types.ts'), /export type RouteFlag = 'diary' \| 'secret' \| 'iban' \| 'card' \| 'health' \| 'router' \| 'unavailable';/);
});
