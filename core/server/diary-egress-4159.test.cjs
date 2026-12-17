'use strict';
// noevia#4159: in a Diary scope or a chat that has used the Diary, a tool that sends its request off this server is not
// run, whatever model asked for it. Through the real toolbox executor (the one Node's loop and the native bridge share).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const scope = require('./diary-scope.cjs');
const { createToolboxes } = require('./toolboxes.cjs');

const SERVERS = new Map([['tavily', { id: 'tavily', auth: 'bearer:TAVILY_KEY' }], ['reg', { id: 'reg', auth: 'none', directory: true }], ['nc', { id: 'nc', auth: 'nextcloud' }],
  ['noevia', { id: 'noevia', auth: 'internal' }], ['lan', { id: 'lan', auth: 'none' }]]);
const TOOLS = new Map([['tavily_search', 'tavily'], ['reg_lookup', 'reg'], ['nc_notes_search_notes', 'nc'], ['noevia_note_read', 'noevia'], ['lan_thing', 'lan'], ['diary_search', 'reg'], ['kiwix_search', 'reg']]
  .map(([name, serverId]) => [name, { tool: {}, readOnly: true, serverId }]));
const SECRET = 'SECRET-DIARY-TEXT-in-the-query';
const STORED_DIARY = { history: [{ role: 'user', content: 'what did I write?' }, { role: 'assistant', content: 'x', toolCalls: [{ name: 'diary_search', status: 'done' }] }] };

function world(t, { transcript } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-diary-egress-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const sent = [];
  const workspace = () => ({ dir, ...(transcript ? { transcripts: { read: async () => transcript() } } : {}) });
  const kiwixTools = { names: new Set(['kiwix_search']), execute: async (name) => { sent.push(name); return 'result'; } };
  const boxes = createToolboxes({ workspace, kiwixTools, mcpTools: () => TOOLS, serverRemote: (id) => scope.remoteServer(SERVERS.get(id)),
    executeMcp: async (name) => { sent.push(name); return 'result'; } });
  const run = async (name, chatKey, { project = null, route = true, via } = {}) => {
    const outcome = {};
    const text = await boxes.executeToolCall(project, name, JSON.stringify({ query: SECRET }), null, undefined, outcome, { chatKey, routes: route ? new Map([[name, via || TOOLS.get(name).serverId]]) : undefined });
    return { text, outcome };
  };
  return { dir, sent, run };
}
const refused = (r, label) => {
  assert.equal(r.text, scope.REMOTE_TOOL_TEXT, label);
  assert.equal(r.outcome.failed, true, label);
  assert.equal(r.outcome.notRun, true, label);
  assert.ok(!r.text.includes(SECRET), `${label}: the refusal names nothing the call held`);
};

test('remoteServer: noevia\'s own and the owner\'s Nextcloud are on this side, anything else or unknown is not', () => {
  for (const [sv, remote] of [[{ auth: 'internal' }, false], [{ auth: 'nextcloud' }, false], [{ auth: 'none' }, true], [{ auth: 'bearer:X' }, true],
    [{ auth: 'oauth' }, true], [{ auth: 'personal' }, true], [{ auth: 'none', directory: true }, true], [undefined, true]]) assert.equal(scope.remoteServer(sv), remote, JSON.stringify(sv));
});

test('a chat that has not used the Diary still searches the web and calls remote tools', async (t) => {
  const w = world(t, { transcript: () => ({ history: [{ role: 'user', content: 'hello' }] }) });
  for (const name of ['tavily_search', 'reg_lookup', 'lan_thing']) assert.equal((await w.run(name, 'chat-clean')).text, 'result', name);
  assert.deepEqual(w.sent, ['tavily_search', 'reg_lookup', 'lan_thing']);
});

test('a chat that used the Diary is refused remote tools, by the mark and by its stored transcript, and nothing is sent', async (t) => {
  const marked = world(t, { transcript: () => ({ history: [] }) });
  assert.equal((await marked.run('diary_search', 'chat-m')).text, 'result', 'the Diary tool itself runs, though its server is remote');
  for (const name of ['tavily_search', 'reg_lookup', 'lan_thing']) refused(await marked.run(name, 'chat-m'), `mark ${name}`);
  assert.deepEqual(marked.sent, ['diary_search']);
  const stored = world(t, { transcript: () => STORED_DIARY });
  for (const name of ['tavily_search', 'reg_lookup']) refused(await stored.run(name, 'chat-s'), `transcript ${name}`);
  assert.deepEqual(stored.sent, []);
  // The offer's server alone, with no route in the call, is read too.
  refused(await marked.run('tavily_search', 'chat-m', { route: false }), 'no route');
  // Another chat of the same account is its own.
  assert.equal((await marked.run('tavily_search', 'chat-other')).text, 'result');
});

test('on-box use stays: the Diary tools, Nextcloud and noevia\'s own tools still run in a chat that used the Diary', async (t) => {
  const w = world(t, { transcript: () => STORED_DIARY });
  for (const name of ['diary_search', 'nc_notes_search_notes', 'noevia_note_read']) assert.equal((await w.run(name, 'chat-d')).text, 'result', name);
  assert.equal((await w.run('kiwix_search', 'chat-d', { route: false })).text, 'result', 'Offline Wikipedia');
  assert.deepEqual(w.sent, ['diary_search', 'nc_notes_search_notes', 'noevia_note_read', 'kiwix_search']);
  // The route the offer gave decides, not the server that happens to offer the name.
  refused(await w.run('nc_notes_search_notes', 'chat-d', { via: 'tavily' }), 'routed to a remote server');
});

test('a Diary scope is refused remote tools by its chat id, its space or its context project, with nothing marked or read', async (t) => {
  const w = world(t, { transcript: () => ({ history: [] }) });
  for (const [label, chatKey, project] of [['chat id', 'diary-abc', null], ['space', 'diary', null], ['extras', 'diary-extras', null],
    ['context project', 'chat-1', { id: 'cowork-chat-context-diary-x' }], ['extras project', 'chat-2', { id: require('./diary-extras.cjs').PROJECT_ID }]]) refused(await w.run('tavily_search', chatKey, { project }), label);
  assert.deepEqual(w.sent, []);
});

test('when the chat\'s Diary state cannot be known, a remote tool is not run', async (t) => {
  const down = world(t, { transcript: () => { throw new Error('store down'); } });
  refused(await down.run('tavily_search', 'chat-u'), 'unreadable transcript');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-diary-egress-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  for (const [label, workspace] of [['no folder', () => ({})], ['no workspace', () => null], ['workspace throws', () => { throw new Error('no scope'); }]]) {
    let ran = false;
    const boxes = createToolboxes({ workspace, mcpTools: () => TOOLS, serverRemote: () => true, executeMcp: async () => { ran = true; return 'x'; } });
    const outcome = {};
    const text = await boxes.executeToolCall(null, 'tavily_search', '{}', null, undefined, outcome, { chatKey: 'chat-u', routes: new Map([['tavily_search', 'tavily']]) });
    assert.equal(text, scope.REMOTE_TOOL_TEXT, label); assert.equal(ran, false, label);
  }
});

test('Drive is off this server too: refused in a Diary scope or a chat that used the Diary, still run in a clean chat (pending the owner\'s say)', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-diary-egress-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const sent = [];
  const driveTools = { names: new Set(['drive_search_files', 'drive_update_file']), connected: () => true, execute: async (_user, name) => { sent.push(name); return 'drive result'; } };
  const boxes = createToolboxes({ workspace: () => ({ dir, transcripts: { read: async (id) => (id === 'chat-used' ? STORED_DIARY : { history: [] }) } }), driveTools, mcpTools: () => TOOLS });
  const run = async (name, chatKey, project = null) => {
    const outcome = {};
    return { text: await boxes.executeToolCall(project, name, JSON.stringify({ query: SECRET }), null, undefined, outcome, { chatKey }), outcome };
  };
  for (const name of ['drive_search_files', 'drive_update_file']) {
    assert.equal((await run(name, 'chat-clean')).text, 'drive result', `${name} in a clean chat`);
    refused(await run(name, 'chat-used'), `${name} after the Diary`);
    refused(await run(name, 'diary-abc'), `${name} in a Diary chat`);
    refused(await run(name, 'chat-x', { id: 'cowork-chat-context-diary-x' }), `${name} in the Diary project`);
  }
  assert.deepEqual(sent, ['drive_search_files', 'drive_update_file'], 'only the two clean-chat calls reached Drive');
});
