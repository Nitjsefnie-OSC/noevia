'use strict';
// noevia#4670: a storage or file tool that touches the Diary folder marks its chat before it runs. Through the real toolbox
// executor. Every place is made up.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { touchesDiaryPlace, isStorageTool, UNMARKED_TEXT } = require('./diary-place.cjs');
const scope = require('./diary-scope.cjs');
const { createToolboxes } = require('./toolboxes.cjs');
const table = require('../contracts/diary-place.v1.vectors.json');

const PLAIN = table.storages.plain;
const READ = 'nc_webdav_read_file';
function world(t, { storage = () => PLAIN, noFolder = false } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-diary-place-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const markedAtCall = [];
  const boxes = createToolboxes({ workspace: () => (noFolder ? {} : { dir }), storageConnection: storage, serverRemote: (id) => id === 'web',
    mcpTools: () => new Map([[READ, { serverId: 'nc' }], ['web_search', { serverId: 'web' }], ['storage_find_files', { serverId: 'noevia' }]]),
    executeMcp: async () => { markedAtCall.push(scope.diaryMarked(dir, 'chat-1')); return 'result'; } });
  const run = async (name, args, { allowed = null, raw } = {}) => {
    const outcome = {};
    return { text: await boxes.executeToolCall(null, name, raw ?? JSON.stringify(args), allowed, undefined, outcome, { chatKey: 'chat-1' }), outcome };
  };
  return { dir, run, markedAtCall, marked: () => scope.diaryMarked(dir, 'chat-1') };
}

test('the place decides, as in the Rust runner', () => {
  let inside = 0;
  for (const row of table.cases) {
    assert.equal(touchesDiaryPlace(row.tool, JSON.stringify(row.args), () => table.storages[row.storage]), row.touches, JSON.stringify(row));
    inside += row.touches ? 1 : 0;
  }
  assert.ok(table.cases.length > 60 && inside > 30 && table.cases.length - inside > 20);
});

test('a connection that throws, or a check that fails, counts as inside', () => {
  const args = JSON.stringify({ path: 'Work/a.md' });
  assert.equal(touchesDiaryPlace(READ, args, () => { throw new Error('store down'); }), true);
  assert.equal(touchesDiaryPlace(READ, args, () => PLAIN, { wasmLoader: () => { throw new Error('module down'); } }), true);
  assert.equal(touchesDiaryPlace(READ, args, () => PLAIN), false);
});

test('the chat is marked before the call runs, and tools that leave this server are then refused in it', async (t) => {
  for (const [name, args] of [[READ, { path: 'Papers/Diary/a.md' }], ['storage_find_files', { name: 'a' }]]) {
    const w = world(t);
    assert.equal((await w.run('web_search', { query: 'x' })).text, 'result');
    assert.equal((await w.run(name, args)).text, 'result');
    assert.deepEqual(w.markedAtCall, [false, true], name);
    assert.equal((await w.run('web_search', { query: 'x' })).text, scope.REMOTE_TOOL_TEXT);
  }
});

test('the mark stays: another process reads it, and a transcript that no longer names the call changes nothing', async (t) => {
  const w = world(t);
  const ask = (chatId) => require('node:child_process').execFileSync(process.execPath, ['-e',
    'require(process.argv[1]).diaryTouched({ workspace: { dir: process.argv[2] }, chatId: process.argv[3], history: [] }).then((r) => console.log(r))',
    path.join(__dirname, 'diary-scope.cjs'), w.dir, chatId], { encoding: 'utf8' }).trim();
  const save = (history) => fs.writeFileSync(path.join(w.dir, 'history-chat-1.json'), JSON.stringify({ history }));
  save([{ role: 'user', content: 'hi' }]);
  assert.equal(ask('chat-1'), 'false');
  await w.run(READ, { path: 'Papers/Diary/a.md' });
  assert.equal(ask('chat-1'), 'true');
  save([]);
  assert.equal(ask('chat-1'), 'true');
  assert.equal(ask('chat-2'), 'false');
});

test('an ordinary folder beside it leaves no mark, nor does a call that is refused unread', async (t) => {
  const w = world(t);
  assert.equal((await w.run(READ, { path: 'Papers/Work/a.md' })).text, 'result');
  assert.match((await w.run(READ, null, { raw: '{"path":"Papers/Diary' })).text, /not valid JSON/);
  assert.match((await w.run(READ, null, { raw: '["Papers/Diary"]' })).text, /must be a JSON object/);
  assert.match((await w.run(READ, { path: 'Papers/Diary/a.md' }, { allowed: new Set() })).text, /not enabled/);
  assert.equal(w.marked(), false);
  assert.deepEqual(w.markedAtCall, [false]);
});

test('a chat that can\'t be marked gets nothing from there, and still reads elsewhere', async (t) => {
  const w = world(t, { noFolder: true });
  const r = await w.run(READ, { path: 'Papers/Diary/a.md' });
  assert.equal(r.text, UNMARKED_TEXT);
  assert.deepEqual(r.outcome, { notRun: true, failed: true });
  assert.deepEqual(w.markedAtCall, []);
  assert.equal((await w.run(READ, { path: 'Papers/Work/a.md' })).text, 'result');
});

test('every tool the file boxes offer is judged by its place, and index.cjs hands over the caller\'s own connection', () => {
  const boxes = require('./mcp-toolbox-manifest.cjs').buildToolboxManifest({ diaryMcpWrite: false, storageTools: true });
  let seen = 0;
  for (const id of ['storage-files', 'nextcloud-files', 'nextcloud-file-comments', 'nextcloud-sharing']) {
    const box = boxes.find((b) => b.id === id);
    assert.ok(box, id);
    for (const name of box.tools) { assert.ok(isStorageTool(name), name); seen += 1; }
  }
  assert.ok(seen >= 20);
  assert.match(fs.readFileSync(path.join(__dirname, 'index.cjs'), 'utf8'), /storageConnection: \(\) => \{ const id = requestScope\.getStore\(\)\?\.authn\?\.user\?\.id \|\| currentWorkspace\(\)\.userId; return id \? authService\.getStorage\(id\) : null; \},/);
  // The Rust runner says the same when it can't mark.
  const rs = ['../..', '../../..'].map((up) => path.join(__dirname, up, 'rs/bins/noevia-server/src/diary_place.rs')).find((f) => fs.existsSync(f));
  assert.ok(fs.readFileSync(rs, 'utf8').includes(`"${UNMARKED_TEXT}"`));
});
