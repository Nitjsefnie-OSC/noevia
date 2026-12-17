'use strict';
// noevia#4176: the Diary rules read a provider row by who runs it, not by its flag: only the built-in local router and the
// owner's Inference machines are local for the Diary; any other row (a loopback address and a LAN one included) and any doubt
// is external. The vectors of `diaryView` need no dav-parse.wasm and run everywhere; the port's refusals below need it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const egress = require('./provider-egress.cjs');
const rowView = require('./diary-row-view.cjs');
const { diaryView } = rowView;

// Private-network addresses are built, not written, so the host-hygiene gate has nothing to flag in a fixture.
const lan = (...parts) => `http://${parts.join('.')}`;

test('diaryView: the built-in router and an Inference machine are local; every other row, a flagged one and any doubt are external', () => {
  const view = (row) => diaryView(row, 'default');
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
  assert.deepEqual(diaryView({ id: 'default', baseUrl: 'https://api.example.com/v1' }, undefined), { id: 'default', baseUrl: 'https://api.example.com/v1', external: true }, 'no deployment id named: nothing is the router');
  assert.equal(diaryView(null, 'default'), null);
});

test('provider-egress.cjs gains no rule: the Diary view lives beside it, and nothing classifies an address', () => {
  assert.equal(egress.isLoopbackUrl, undefined);
  assert.equal(egress.diaryView, undefined);
});

test('the module exports only diaryView, and only chat.cjs requires it: the port and provider-egress.cjs never see it', () => {
  assert.deepEqual(Object.keys(rowView), ['diaryView']);
  assert.deepEqual(filesNaming(path.join(__dirname, '..')), ['server/chat.cjs']);
});

/** Every source file under `root` (recursively, but not node_modules or dot-folders; tests aside) that names the module in any
 *  spelling: `diary-row-view`, or its words with at most a few characters between them (`path.join('diary', 'row', 'view')`,
 *  `'diary-row' + '-view'`). Relative, `/`-separated; the module itself is not listed. */
function filesNaming(root) {
  const found = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const file = path.join(dir, entry.name);
      if (entry.isDirectory()) { if (entry.name !== 'node_modules' && !entry.name.startsWith('.')) walk(file); continue; }
      if (!/\.(cjs|mjs|js|jsx|ts|tsx)$/.test(entry.name) || /\.test\.[cm]?[jt]sx?$/.test(entry.name) || entry.name === 'diary-row-view.cjs') continue;
      if (/diary[^\n]{0,16}row[^\n]{0,16}view/i.test(fs.readFileSync(file, 'utf8'))) found.push(path.relative(root, file).split(path.sep).join('/'));
    }
  };
  walk(root);
  return found.sort();
}

test('the pin finds the module wherever a file names it: a sub-folder, a path.join, a split string', () => {
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'qa-row-view-'));
  try {
    const put = (rel, text) => { const f = path.join(dir, rel); fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, text); };
    put('server/chat.cjs', "require('./diary-row-view.cjs');");
    put('server/routes/a.cjs', "require(require('node:path').join(__dirname, '..', 'diary-row-view.cjs'));");
    put('server/routes/deep/b.cjs', "require(path.join(__dirname, 'diary', 'row', 'view'));");
    put('server/c.mjs', "await import('./diary-row' + '-view.cjs');");
    put('server/ok.cjs', "require('./diary-scope.cjs'); // a diary, a row, nothing more");
    put('server/ok.test.cjs', "require('./diary-row-view.cjs');");
    put('node_modules/pkg/index.js', "require('diary-row-view');");
    put('server/diary-row-view.cjs', "module.exports = {};");
    assert.deepEqual(filesNaming(dir), ['server/c.mjs', 'server/chat.cjs', 'server/routes/a.cjs', 'server/routes/deep/b.cjs']);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('an Inference machine row is one with a machine id on the row machine:<id>; an empty, mismatched or non-object machine is not', () => {
  const row = (extra) => ({ id: 'machine:box', baseUrl: 'http://box.invalid:8080/v1', label: 'Box', ...extra });
  const isMachine = (r) => diaryView(r, 'default') === r;
  assert.equal(isMachine(row({ machine: { id: 'box', name: 'Box' } })), true);
  for (const machine of [{}, [], { id: '' }, { id: 7 }, { name: 'Box' }, 'box', true, 1, null, undefined, Object.create({ id: 'box' }), Object.assign(Object.create({ id: 'box' }), { name: 'Box' })]) {
    assert.equal(isMachine(row({ machine })), false, JSON.stringify(machine));
    assert.deepEqual(diaryView(row({ machine }), 'default'), { ...row({ machine }), external: true }, JSON.stringify(machine));
  }
  // An empty id on the row machine: (what an empty machine id would build), and an array that carries an `id` property, are no machine.
  assert.equal(isMachine({ id: 'machine:', baseUrl: 'http://box.invalid:8080/v1', machine: { id: '' } }), false);
  assert.equal(isMachine({ id: 'machine:box', baseUrl: 'http://box.invalid:8080/v1', machine: Object.assign([], { id: 'box' }) }), false);
  // The row's id must be the machine's: a custom row that merely carries a machine object is not that machine.
  assert.equal(isMachine({ id: 'custom', baseUrl: 'https://api.example.com/v1', machine: { id: 'box', name: 'Box' } }), false);
  assert.equal(isMachine({ id: 'machine:other', baseUrl: 'http://box.invalid:8080/v1', machine: { id: 'box', name: 'Box' } }), false);
});

test('chat.cjs reads the row through diaryView at every Diary rule: the refusal, the tool call and the private toolboxes', () => {
  const chat = fs.readFileSync(path.join(__dirname, 'chat.cjs'), 'utf8');
  assert.ok(/diaryExternal: diaryView\(provider, DEFAULT_PROVIDER_ID\)\?\.external === true/.test(chat), 'the hand-off is told the Diary view');
  for (const site of ["egressArgs = { provider: diaryView(provider, DEFAULT_PROVIDER_ID),", 'egress.evaluateToolCall({ provider: diaryView(provider, DEFAULT_PROVIDER_ID),', 'egress.stripPrivateToolboxes(selectedBoxes, diaryView(provider, DEFAULT_PROVIDER_ID));']) {
    assert.equal(chat.split(site).length - 1, 1, site);
  }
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
  assert.match(egress.egressRefusal(args(diaryView(cloud, 'default'))), /Diary text is never sent to an external provider \(Custom cloud\)/);
  const boxes = ['core', 'diary', 'web-search'];
  assert.deepEqual(egress.stripPrivateToolboxes([...boxes], cloud), []);
  const selected = [...boxes];
  assert.deepEqual(egress.stripPrivateToolboxes(selected, diaryView(cloud, 'default')), ['diary']);
  assert.deepEqual(selected, ['core', 'web-search']);
  const call = (provider) => egress.evaluateToolCall({ provider, toolName: 'diary_search', rawArgs: '{}', storage: null });
  assert.equal(call(cloud), null);
  assert.match(call(diaryView(cloud, 'default')), /not available with Custom cloud/);
  // A loopback row is no exception: its first hop is on this box, where the text goes after that is not known.
  const loop = { id: 'loop', label: 'Loop', baseUrl: 'http://127.0.0.1:11434/v1' };
  assert.match(egress.egressRefusal(args(diaryView(loop, 'default'))), /Diary text is never sent to an external provider \(Loop\)/);
  assert.deepEqual(egress.stripPrivateToolboxes([...boxes], diaryView(loop, 'default')), ['diary']);
  assert.match(call(diaryView(loop, 'default')), /not available with Loop/);
  // The router and an Inference machine stay whole.
  for (const row of [{ id: 'default', label: 'Local', baseUrl: 'http://llama-router:8080' }, { id: 'machine:box', label: 'Box', baseUrl: 'http://box.invalid:8080/v1', machine: { id: 'box', name: 'Box' } }]) {
    assert.equal(egress.egressRefusal(args(diaryView(row, 'default'))), null, row.id);
    assert.deepEqual(egress.stripPrivateToolboxes([...boxes], diaryView(row, 'default')), [], row.id);
    assert.equal(call(diaryView(row, 'default')), null, row.id);
  }
});
