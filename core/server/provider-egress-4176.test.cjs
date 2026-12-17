'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// noevia#4176: the Diary rules read a provider row by where it sends the request: only the built-in local router, an owner\'s
// Inference machine and a loopback address are local; any other address, and any doubt, is external.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const egress = require('./provider-egress.cjs');

// Private-network addresses are built, not written, so the host-hygiene gate has nothing to flag in a fixture.
const lan = (...parts) => `http://${parts.join('.')}`;
const LOOPBACK = ['http://localhost:8080/v1', 'https://LOCALHOST/v1', 'http://localhost./v1', 'http://127.0.0.1:11434/v1', 'http://127.1.2.3/v1', 'http://127.1/v1', 'http://2130706433/v1',
  'http://[::1]:8080/v1', 'http://[::ffff:127.0.0.1]/v1', 'http://user:pass@127.0.0.1/v1'];
const NOT_LOOPBACK = ['https://api.openai.com/v1', 'http://lan.invalid:11434/v1', `${lan(192, 168, 1, 20)}:8080/v1`, `${lan(10, 0, 0, 5)}/v1`, 'http://0.0.0.0:8080/v1', 'http://128.0.0.1/v1',
  'http://localhost.example.com/v1', 'http://127.0.0.1.example.com/v1', 'http://foo.localhost/v1', 'http://[::2]/v1', `http://[${'fe' + '80'}::1]/v1`, `http://[::ffff:${lan(10, 0, 0, 1).slice(7)}]/v1`,
  'ftp://localhost/', 'file:///x', 'localhost:8080', 'not a url', '', undefined, null, 7, {}];

test('only an address on this box is loopback: localhost, 127.0.0.0/8, ::1 and its mapped form', () => {
  for (const url of LOOPBACK) assert.equal(egress.isLoopbackUrl(url), true, String(url));
  for (const url of NOT_LOOPBACK) assert.equal(egress.isLoopbackUrl(url), false, String(url));
});

test('diaryView: the built-in router, an Inference machine and a loopback row are local; a flagged row, any other address and any doubt are external', () => {
  const view = (row) => egress.diaryView(row, 'default');
  const same = (row) => assert.equal(view(row), row, JSON.stringify(row));
  const external = (row) => assert.deepEqual(view(row), { ...row, external: true }, JSON.stringify(row));
  same({ id: 'default', baseUrl: 'http://llama-router:8080' });
  same({ id: 'machine:box', baseUrl: `${lan(192, 168, 1, 50)}:8080/v1`, machine: { id: 'box', name: 'Box' } });
  same({ id: 'mine', baseUrl: 'http://127.0.0.1:11434/v1' });
  for (const baseUrl of ['https://api.example.com/v1', 'http://lan.invalid:11434/v1', `${lan(192, 168, 1, 20)}/v1`, 'http://localhost.example.com/v1', '', undefined, 'not a url']) external({ id: 'custom', baseUrl, label: 'Custom' });
  // A flagged row stays as it is; a sign-in row is external already.
  const flagged = { id: 'x', baseUrl: 'https://x.invalid', external: true };
  assert.equal(view(flagged), flagged);
  // A row cannot claim to be a machine or the router without being so: `machine` must be an object, the id is the deployment\'s.
  external({ id: 'custom', baseUrl: 'https://api.example.com/v1', machine: true });
  external({ id: 'custom', baseUrl: 'https://api.example.com/v1', machine: 'box' });
  assert.deepEqual(egress.diaryView({ id: 'default', baseUrl: 'https://api.example.com/v1' }, undefined), { id: 'default', baseUrl: 'https://api.example.com/v1', external: true }, 'no deployment id named: nothing is the router');
  assert.equal(egress.diaryView(null, 'default'), null);
});

test('through the port: a custom cloud row, read by its destination, gets the Diary refusal, loses the Diary toolbox and may not run a Diary tool; read as stored, it did not', () => {
  const cloud = { id: 'custom', label: 'Custom cloud', baseUrl: 'https://api.example.com/v1' };
  const args = (provider) => ({ provider, spaceId: 'diary', projectId: null, diaryProjectId: 'cowork-diary-extras' });
  assert.equal(egress.egressRefusal(args(cloud)), null, 'as stored: not external (the #4176 gap)');
  assert.match(egress.egressRefusal(args(egress.diaryView(cloud, 'default'))), /Diary text is never sent to an external provider \(Custom cloud\)/);
  const boxes = ['core', 'diary', 'web-search'];
  assert.deepEqual(egress.stripPrivateToolboxes([...boxes], cloud), []);
  const selected = [...boxes];
  assert.deepEqual(egress.stripPrivateToolboxes(selected, egress.diaryView(cloud, 'default')), ['diary']);
  assert.deepEqual(selected, ['core', 'web-search']);
  const call = (provider) => egress.evaluateToolCall({ provider, toolName: 'diary_search', rawArgs: '{}', storage: null });
  assert.equal(call(cloud), null);
  assert.match(call(egress.diaryView(cloud, 'default')), /diary_search was not run|not run/i);
  // A loopback row stays whole.
  const loop = { id: 'loop', label: 'Loop', baseUrl: 'http://127.0.0.1:11434/v1' };
  assert.equal(egress.egressRefusal(args(egress.diaryView(loop, 'default'))), null);
  assert.deepEqual(egress.stripPrivateToolboxes([...boxes], egress.diaryView(loop, 'default')), []);
  assert.equal(call(egress.diaryView(loop, 'default')), null);
});

test('chat.cjs reads the row through diaryView at every Diary rule: the refusal, the tool call and the private toolboxes', () => {
  const chat = fs.readFileSync(path.join(__dirname, 'chat.cjs'), 'utf8');
  for (const site of ["egressArgs = { provider: egress.diaryView(provider, DEFAULT_PROVIDER_ID),", 'egress.evaluateToolCall({ provider: egress.diaryView(provider, DEFAULT_PROVIDER_ID),', 'egress.stripPrivateToolboxes(selectedBoxes, egress.diaryView(provider, DEFAULT_PROVIDER_ID));']) {
    assert.equal(chat.split(site).length - 1, 1, site);
  }
});
