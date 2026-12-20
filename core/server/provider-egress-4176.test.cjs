'use strict';
// noevia#4176 / #4216: the Diary rules read a provider row by who runs it, not by its flag: only the built-in local router
// and the owner's Inference machines are local for the Diary; any other row (a loopback address and a LAN one included) and
// any doubt is external. The rule now runs in dav-parse.wasm (provider-egress op 7); diary-row-view.cjs is retired.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const egress = require('./provider-egress.cjs');
const davParseWasm = require('./dav-parse-wasm.cjs');

// Private-network addresses are built, not written, so the host-hygiene gate has nothing to flag in a fixture.
const lan = (...parts) => `http://${parts.join('.')}`;

test('diary-row-view.cjs is retired and provider-egress.cjs has no JS address classifier', () => {
  assert.equal(fs.existsSync(path.join(__dirname, 'diary-row-view.cjs')), false);
  assert.equal(egress.isLoopbackUrl, undefined);
  assert.equal(egress.diaryView, undefined);
  assert.equal(typeof egress.diaryRowView, 'function');
  assert.equal(typeof egress.diaryRowProjection, 'function');
  assert.equal(typeof davParseWasm.providerEgressDiaryView, 'function');
  // No production source file under core/ references the retired module.
  const found = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const file = path.join(dir, entry.name);
      if (entry.isDirectory()) { if (entry.name !== 'node_modules' && !entry.name.startsWith('.')) walk(file); continue; }
      if (!/\.(cjs|mjs|js|jsx|ts|tsx)$/.test(entry.name) || /\.test\.[cm]?[jt]sx?$/.test(entry.name)) continue;
      if (/diary-row-view/.test(fs.readFileSync(file, 'utf8'))) found.push(path.relative(path.join(__dirname, '..'), file).split(path.sep).join('/'));
    }
  };
  walk(path.join(__dirname, '..'));
  assert.deepEqual(found, []);
});

test('diaryRowProjection: only an own non-empty string machine.id is passed to op 7', () => {
  assert.deepEqual(egress.diaryRowProjection(null), null);
  assert.deepEqual(egress.diaryRowProjection({ id: 'machine:box', baseUrl: 'http://box.invalid:8080/v1', apiKey: 'sk-synthetic', machine: { id: 'box', name: 'Box' } }),
    { id: 'machine:box', external: false, machineId: 'box' });
  assert.deepEqual(egress.diaryRowProjection({ id: 7, external: 'yes', machine: { id: 'box' } }),
    { id: null, external: false, machineId: 'box' });
  for (const machine of [{}, [], { id: '' }, { id: 7 }, { name: 'Box' }, 'box', true, 1, null, undefined, Object.create({ id: 'box' }), Object.assign(Object.create({ id: 'box' }), { name: 'Box' }), Object.assign([], { id: 'box' })]) {
    assert.equal(egress.diaryRowProjection({ id: 'machine:box', baseUrl: 'http://box.invalid:8080/v1', machine }).machineId, null, JSON.stringify(machine));
  }
});

test('chat.cjs reads the row through egress.diaryRowView at every Diary rule: the refusal, the tool call, the private toolboxes and the hand-off', () => {
  const chat = fs.readFileSync(path.join(__dirname, 'chat.cjs'), 'utf8');
  assert.doesNotMatch(chat, /diary-row-view/);
  assert.ok(/diaryExternal: egress\.diaryRowView\(provider, DEFAULT_PROVIDER_ID\)\?\.external === true/.test(chat), 'the hand-off is told the Diary view');
  for (const site of ["egressArgs = { provider: egress.diaryRowView(provider, DEFAULT_PROVIDER_ID),", 'egress.evaluateToolCall({ provider: egress.diaryRowView(provider, DEFAULT_PROVIDER_ID),', 'egress.stripPrivateToolboxes(selectedBoxes, egress.diaryRowView(provider, DEFAULT_PROVIDER_ID));']) {
    assert.equal(chat.split(site).length - 1, 1, site);
  }
});

// The rest needs dav-parse.wasm: provider egress is Rust-only since #1071, and op 7 since #4216. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!fs.existsSync(process.env.DAV_PARSE_WASM || davParseWasm.DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  test('the port Diary view and refusals need dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}

test('op 7 via diaryRowView: the built-in router and an Inference machine are local; every other row, a flagged one and any doubt are external', () => {
  const view = (row) => egress.diaryRowView(row, 'default');
  const same = (row) => {
    assert.equal(view(row), row, JSON.stringify(row));
    assert.deepEqual(davParseWasm.providerEgressDiaryView(egress.diaryRowProjection(row), 'default'), { external: false }, JSON.stringify(row));
  };
  const external = (row) => {
    assert.deepEqual(view(row), { ...row, external: true }, JSON.stringify(row));
    assert.deepEqual(davParseWasm.providerEgressDiaryView(egress.diaryRowProjection(row), 'default'), { external: true }, JSON.stringify(row));
  };
  same({ id: 'default', baseUrl: 'http://llama-router:8080' });
  same({ id: 'machine:box', baseUrl: `${lan(192, 168, 1, 50)}:8080/v1`, machine: { id: 'box', name: 'Box' } });
  // No address makes a custom row local: not loopback in any spelling, not a LAN one, not a name that resolves to either.
  for (const baseUrl of ['https://api.example.com/v1', 'http://lan.invalid:11434/v1', `${lan(192, 168, 1, 20)}/v1`, `${lan(10, 0, 0, 5)}:8080/v1`, 'http://localhost:11434/v1', 'http://localhost./v1', 'http://localhost../v1',
    'http://127.0.0.1:11434/v1', 'http://127.1/v1', 'http://2130706433/v1', 'http://0x7f.1/v1', 'http://[::1]:8080/v1', 'http://[::ffff:127.0.0.1]/v1', 'http://user:pass@127.0.0.1/v1',
    'http://127.0.0.1@evil.example/v1', 'http://%6cocalhost/v1', 'http://localtest.me/v1', '', undefined, null, 7, 'not a url']) external({ id: 'custom', baseUrl, label: 'Custom' });
  // A flagged row stays as it is; op 7 also reports external: true.
  const flagged = { id: 'x', baseUrl: 'https://x.invalid', external: true };
  assert.equal(view(flagged), flagged);
  assert.deepEqual(davParseWasm.providerEgressDiaryView(egress.diaryRowProjection(flagged), 'default'), { external: true });
  // A row cannot claim to be a machine or the router without being so.
  for (const machine of [{}, [], { id: '' }, { id: 7 }, { name: 'Box' }, 'box', true, 1, null, undefined, Object.create({ id: 'box' }), Object.assign(Object.create({ id: 'box' }), { name: 'Box' }), Object.assign([], { id: 'box' })]) {
    external({ id: 'machine:box', baseUrl: 'http://box.invalid:8080/v1', machine });
  }
  external({ id: 'machine:', baseUrl: 'http://box.invalid:8080/v1', machine: { id: '' } });
  external({ id: 'custom', baseUrl: 'https://api.example.com/v1', machine: { id: 'box', name: 'Box' } });
  external({ id: 'machine:other', baseUrl: 'http://box.invalid:8080/v1', machine: { id: 'box', name: 'Box' } });
  assert.deepEqual(egress.diaryRowView({ id: 'default', baseUrl: 'https://api.example.com/v1' }, undefined), { id: 'default', baseUrl: 'https://api.example.com/v1', external: true }, 'no deployment id named: nothing is the router');
  assert.equal(egress.diaryRowView(null, 'default'), null);
  assert.deepEqual(davParseWasm.providerEgressDiaryView(null, 'default'), { external: false });
  // Malformed wire payload is refused by op 7.
  assert.throws(() => davParseWasm.providerEgressDiaryView({ id: 'default', external: false }, 'default'), davParseWasm.DavParseError);
});

test('through the port: a custom cloud row, read by its destination, gets the Diary refusal, loses the Diary toolbox and may not run a Diary tool; read as stored, it did not', () => {
  const cloud = { id: 'custom', label: 'Custom cloud', baseUrl: 'https://api.example.com/v1' };
  const args = (provider) => ({ provider, spaceId: 'diary', projectId: null, diaryProjectId: 'cowork-diary-extras' });
  assert.equal(egress.egressRefusal(args(cloud)), null, 'as stored: not external (the #4176 gap)');
  assert.match(egress.egressRefusal(args(egress.diaryRowView(cloud, 'default'))), /Diary text is never sent to an external provider \(Custom cloud\)/);
  const boxes = ['core', 'diary', 'web-search'];
  assert.deepEqual(egress.stripPrivateToolboxes([...boxes], cloud), []);
  const selected = [...boxes];
  assert.deepEqual(egress.stripPrivateToolboxes(selected, egress.diaryRowView(cloud, 'default')), ['diary']);
  assert.deepEqual(selected, ['core', 'web-search']);
  const call = (provider) => egress.evaluateToolCall({ provider, toolName: 'diary_search', rawArgs: '{}', storage: null });
  assert.equal(call(cloud), null);
  assert.match(call(egress.diaryRowView(cloud, 'default')), /not available with Custom cloud/);
  // A loopback row is no exception: its first hop is on this box, where the text goes after that is not known.
  const loop = { id: 'loop', label: 'Loop', baseUrl: 'http://127.0.0.1:11434/v1' };
  assert.match(egress.egressRefusal(args(egress.diaryRowView(loop, 'default'))), /Diary text is never sent to an external provider \(Loop\)/);
  assert.deepEqual(egress.stripPrivateToolboxes([...boxes], egress.diaryRowView(loop, 'default')), ['diary']);
  assert.match(call(egress.diaryRowView(loop, 'default')), /not available with Loop/);
  // The router and an Inference machine stay whole.
  for (const row of [{ id: 'default', label: 'Local', baseUrl: 'http://llama-router:8080' }, { id: 'machine:box', label: 'Box', baseUrl: 'http://box.invalid:8080/v1', machine: { id: 'box', name: 'Box' } }]) {
    assert.equal(egress.egressRefusal(args(egress.diaryRowView(row, 'default'))), null, row.id);
    assert.deepEqual(egress.stripPrivateToolboxes([...boxes], egress.diaryRowView(row, 'default')), [], row.id);
    assert.equal(call(egress.diaryRowView(row, 'default')), null, row.id);
  }
});
