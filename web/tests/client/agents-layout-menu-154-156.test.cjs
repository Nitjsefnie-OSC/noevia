'use strict';
// #154: the Agents layout menu rows had a fixed height, so wrapped descriptions printed over each other, and the menu touched the screen edge on phones.
// #156: Operator Console session rows: the done check (12px) and the other dots (8px) sat in different-width slots, so titles did not line up.
// Source pins for the classes plus a jsdom render of the console rows (tests/client/v2-dom-harness.cjs).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const read = (p) => fs.readFileSync(path.join(__dirname, '..', '..', p), 'utf8');
const menuSrc = read('src/v2/components/ui/dropdown-menu.tsx');
const agentsSrc = read('src/v2/surfaces/Agents.tsx');

test('#154 dropdown items have a minimum height, never a fixed one, so wrapped descriptions get room', () => {
  const item = /function DropdownMenuItem[\s\S]*?\n}\n/.exec(menuSrc)[0];
  assert.match(item, /\bmin-h-row\b/);
  assert.doesNotMatch(item, /(?<![-\w])h-row\b/);
  assert.doesNotMatch(item, /(?<![-\w])h-\d/);
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const TASKS = [
  { id: 't-run', title: 'Running task', channel: 'ops', state: 'running', elapsed: '1m', bucket: 'active' },
  { id: 't-done', title: 'Done task', channel: 'ops', state: 'done', elapsed: '9m', bucket: 'today' },
  { id: 't-queued', title: 'Queued task', channel: 'ops', state: 'queued', elapsed: 'queued', bucket: 'today' },
  { id: 't-need', title: 'Needs input task', channel: 'ops', state: 'needs-input', elapsed: '2m', bucket: 'active' },
  { id: 't-fail', title: 'Failed task', channel: 'ops', state: 'failed', elapsed: '3m', bucket: 'today' },
  { id: 't-can', title: 'Cancelled task', channel: 'ops', state: 'cancelled', elapsed: '4m', bucket: 'today' },
  { id: 't-int', title: 'Interrupted task', channel: 'ops', state: 'interrupted', elapsed: '5m', bucket: 'today' },
];

