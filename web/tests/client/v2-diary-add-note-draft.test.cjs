'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const EDITOR = path.resolve(__dirname, '../../src/v2/surfaces/DiaryEditor.tsx');

test('DiaryEditor addNote keeps compose draft and avoids phantom note until save succeeds', () => {
  const src = fs.readFileSync(EDITOR, 'utf8');
  const start = src.indexOf('const addNote =');
  assert.notEqual(start, -1, 'addNote must exist in DiaryEditor.tsx');
  const end = src.indexOf('const saveNote =', start);
  const body = src.slice(start, end);
  assert.match(body, /await save\(/, 'addNote must await save() before clearing compose');
  assert.doesNotMatch(body, /setText\(next\);[\s\S]*void save\(/, 'addNote must not optimistically mutate text or clear compose before save succeeds');
});
