'use strict';
// #398: the create/edit project name fields silently let a user type past what the server keeps;
// both server call sites (the project create and the config route) truncate to 120 characters and
// are the Rust front's since #2191. The fix adds a client-side maxLength/counter reading the same
// cap; these tests pin that one JSON file (project-limits.json) is the only place the number 120 is
// allowed to live, which src/project-limits.ts gives the UI, and that Node keeps no copy of it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { nameMaxLength } = require('../contracts/project-limits.json');

test('project-limits.json defines the 120-character cap the #398 fix reads on both client and server', () => {
  assert.equal(nameMaxLength, 120);
});

test('projects.cjs keeps no copy of the name cap: the Rust front cuts project names', () => {
  const src = fs.readFileSync(path.join(__dirname, 'projects.cjs'), 'utf8');
  assert.doesNotMatch(src, /slice\(0, 120\)/, 'the literal 120 must not reappear once the shared constant exists');
  assert.doesNotMatch(src, /function createProject\b/);
});

test('the client reads the identical JSON file (src/project-limits.ts), so the dialogs cannot drift from the server cap', () => {
  const file = [path.join(__dirname, '../src/shared/project-limits.ts'), path.join(__dirname, '../../web/src/shared/project-limits.ts')].find((p) => fs.existsSync(p));
  assert.ok(file, 'web/src/shared/project-limits.ts not found');
  const src = fs.readFileSync(file, 'utf8');
  assert.match(src, /project-limits\.json/);
  assert.match(src, /PROJECT_NAME_MAX_LENGTH/);
});

test('both create and edit project dialogs read PROJECT_NAME_MAX_LENGTH instead of a hardcoded cap', () => {
  const file = [path.join(__dirname, '../src/v2/surfaces/Projects.tsx'), path.join(__dirname, '../../web/src/v2/surfaces/Projects.tsx')].find((p) => fs.existsSync(p));
  assert.ok(file, 'web/src/v2/surfaces/Projects.tsx not found');
  const src = fs.readFileSync(file, 'utf8');
  const inputs = src.match(/<Input\b[^\n]*aria-label=\{t\('projects\.new\.nameAria'\)\}[^\n]*\/>/g) || [];
  assert.equal(inputs.length, 2, 'expected both EditProjectDialog and NewProjectDialog name inputs');
  for (const input of inputs) {
    assert.match(input, /maxLength=\{PROJECT_NAME_MAX_LENGTH\}/, input);
    assert.doesNotMatch(input, /maxLength=\{\d+\}/, input);
  }
});
