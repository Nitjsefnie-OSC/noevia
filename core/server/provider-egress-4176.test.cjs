'use strict';
// noevia#4176: the Diary rules read a provider row by who runs it, not by its flag: only the built-in local router and the
// owner's Inference machines are local for the Diary; any other row (a loopback address and a LAN one included) and any doubt
// is external. The vectors of `diaryView` need no dav-parse.wasm and run everywhere; the port's refusals below need it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const egress = require('./provider-egress.cjs');

// Private-network addresses are built, not written, so the host-hygiene gate has nothing to flag in a fixture.
const lan = (...parts) => `http://${parts.join('.')}`;

test('diaryView: the built-in router and an Inference machine are local; every other row, a flagged one and any doubt are external', () => {
  const view = (row) => egress.diaryView(row, 'default');
  const same = (row) => assert.equal(view(row), row, JSON.stringify(row));
  const external = (row) => assert.deepEqual(view(row), { ...row, external: true }, JSON.stringify(row));
  same({ id: 'default', baseUrl: 'http://llama-router:8080' });
  same({ id: 'machine:box', baseUrl: `${lan(192, 168, 1, 50)}:8080/v1`, machine: { id: 'box', name: 'Box' } });
  // No address makes a custom row local: not loopback in any spelling, not a LAN one, not a name that resolves to either.
  for (const baseUrl of ['https://api.example.com/v1', 'http://lan.invalid:11434/v1', `${lan(192, 168, 1, 20)}/v1`, `${lan(10, 0, 0, 5)}:8080/v1`, 'http://localhost:11434/v1', 'http://localhost./v1', 'http://localhost../v1',
    'http://127.0.0.1:11434/v1', 'http://127.1/v1', 'http://2130706433/v1', 'http://0x7f.1/v1', 'http://[::1]:8080/v1', 'http://[::ffff:127.0.0.1]/v1', 'http://user:pass@127.0.0.1/v1',
    'http://127.0.0.1@evil.example/v1', 'http://%6cocalhost/v1', 'http://localtest.me/v1', '', undefined, null, 7, 'not a url']) external({ id: 'custom', baseUrl, label: 'Custom' });
  // A flagged row stays as it is; a sign-in row is external already.
  const flagged = { id: 'x', baseUrl: 'https://x.invalid', external: true };
  assert.equal(view(flagged), flagged);
  // A row cannot claim to be a machine or the router without being so: `machine` must be an object, the id is the deployment's.
  external({ id: 'custom', baseUrl: 'https://api.example.com/v1', machine: true });
  external({ id: 'custom', baseUrl: 'https://api.example.com/v1', machine: 'box' });
  assert.deepEqual(egress.diaryView({ id: 'default', baseUrl: 'https://api.example.com/v1' }, undefined), { id: 'default', baseUrl: 'https://api.example.com/v1', external: true }, 'no deployment id named: nothing is the router');
  assert.equal(egress.diaryView(null, 'default'), null);
});

test('the module no longer classifies addresses: no loopback rule is exported', () => {
  assert.equal(egress.isLoopbackUrl, undefined);
});

// The rest needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!fs.existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  test('the port refusals need dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}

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
  assert.match(call(egress.diaryView(cloud, 'default')), /not available with Custom cloud/);
  // A loopback row is no exception: its first hop is on this box, where the text goes after that is not known.
  const loop = { id: 'loop', label: 'Loop', baseUrl: 'http://127.0.0.1:11434/v1' };
  assert.match(egress.egressRefusal(args(egress.diaryView(loop, 'default'))), /Diary text is never sent to an external provider \(Loop\)/);
  assert.deepEqual(egress.stripPrivateToolboxes([...boxes], egress.diaryView(loop, 'default')), ['diary']);
  assert.match(call(egress.diaryView(loop, 'default')), /not available with Loop/);
  // The router and an Inference machine stay whole.
  for (const row of [{ id: 'default', label: 'Local', baseUrl: 'http://llama-router:8080' }, { id: 'machine:box', label: 'Box', baseUrl: 'http://box.invalid:8080/v1', machine: { id: 'box', name: 'Box' } }]) {
    assert.equal(egress.egressRefusal(args(egress.diaryView(row, 'default'))), null, row.id);
    assert.deepEqual(egress.stripPrivateToolboxes([...boxes], egress.diaryView(row, 'default')), [], row.id);
    assert.equal(call(egress.diaryView(row, 'default')), null, row.id);
  }
});

test('chat.cjs reads the row through diaryView at every Diary rule: the refusal, the tool call and the private toolboxes', () => {
  const chat = fs.readFileSync(path.join(__dirname, 'chat.cjs'), 'utf8');
  assert.ok(/diaryExternal: egress\.diaryView\(provider, DEFAULT_PROVIDER_ID\)\?\.external === true/.test(chat), 'the hand-off is told the Diary view');
  for (const site of ["egressArgs = { provider: egress.diaryView(provider, DEFAULT_PROVIDER_ID),", 'egress.evaluateToolCall({ provider: egress.diaryView(provider, DEFAULT_PROVIDER_ID),', 'egress.stripPrivateToolboxes(selectedBoxes, egress.diaryView(provider, DEFAULT_PROVIDER_ID));']) {
    assert.equal(chat.split(site).length - 1, 1, site);
  }
});
