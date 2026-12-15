'use strict';
// L38 F8 (follow-up to #3960): the personal-tools gate on the Node-deferred turns. Pure functions over synthetic ids.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const { isPersonalBox, boxAllowed, automaticAdditions, NON_PERSONAL_BOXES } = require('./tools-mode.cjs');

test('the personal set is deny-by-default: only the listed public boxes are not personal', () => {
  for (const id of ['diary', 'storage-files', 'gdrive', 'nextcloud-files', 'nextcloud-calendar', 'brain-notes', 'some-mcp-server', '']) assert.equal(isPersonalBox(id), true, id);
  for (const id of ['core', 'project-docs', 'web-search', 'web-crawl', 'offline-wikipedia']) assert.equal(isPersonalBox(id), false, id);
  for (const id of [7, null, undefined]) assert.equal(isPersonalBox(id), false, String(id), 'not a string is not a box');
});

test('Node and Rust list the same non-personal boxes (one list, two copies: this fails if they drift)', () => {
  const src = fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'crates', 'chat-egress', 'src', 'lib.rs'), 'utf8');
  const arr = /pub const NON_PERSONAL_BOXES:\s*\[&str;\s*(\d+)\]\s*=\s*\[([^\]]*)\]/.exec(src);
  assert.ok(arr, 'NON_PERSONAL_BOXES not found in chat-egress');
  const rust = [...arr[2].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  assert.equal(Number(arr[1]), rust.length);
  assert.deepEqual([...rust].sort(), [...NON_PERSONAL_BOXES].sort());
  assert.match(src, /pub fn is_personal_box\(id: &str\) -> bool \{\s*!NON_PERSONAL_BOXES\.contains\(&id\)\s*\}/, 'the Rust rule is deny by default');
});

test('boxAllowed: without the gate nothing changes; with it a personal box needs a pick, the Diary or a saved opt-in', () => {
  assert.equal(boxAllowed('diary', undefined), true);
  assert.equal(boxAllowed('diary', { gate: false }), true);
  const g = { gate: true };
  assert.equal(boxAllowed('diary', g), false);
  assert.equal(boxAllowed('nextcloud-files', g), false);
  assert.equal(boxAllowed('web-search', g), true);
  assert.equal(boxAllowed('core', g), true);
  assert.equal(boxAllowed('diary', { ...g, explicit: true }), true);
  assert.equal(boxAllowed('diary', { ...g, diaryContext: true }), true);
  assert.equal(boxAllowed('gdrive', { ...g, personalOn: ['gdrive'] }), true);
  assert.equal(boxAllowed('diary', { ...g, personalOn: ['gdrive'] }), false);
});

test('boxAllowed: a box the person turned off is never allowed, but core cannot be turned off', () => {
  assert.equal(boxAllowed('web-search', { gate: true, off: ['web-search'] }), false);
  assert.equal(boxAllowed('diary', { gate: true, diaryContext: true, off: ['diary'] }), false);
  assert.equal(boxAllowed('core', { gate: true, off: ['core'] }), true);
});

test('automaticAdditions: `allow` keeps a personal box the wording names out of the turn', () => {
  const boxes = [
    { id: 'nextcloud-files', tools: [{ type: 'function', function: { name: 'nc_list' } }] },
    { id: 'diary', tools: [{ type: 'function', function: { name: 'diary_search' } }] },
  ];
  const input = { message: 'list my files and check my diary', base: ['core'], boxes, connectorBoxes: new Set(), isWriteTool: () => false, privateData: true };
  assert.deepEqual(automaticAdditions(input).sort(), ['diary', 'nextcloud-files']);
  assert.deepEqual(automaticAdditions({ ...input, allow: (id) => boxAllowed(id, { gate: true }) }), []);
  assert.deepEqual(automaticAdditions({ ...input, allow: (id) => boxAllowed(id, { gate: true, personalOn: ['diary'] }) }), ['diary']);
});
