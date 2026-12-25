'use strict';
// noevia#4074: the Diary scope helper, and the mark the one tool executor leaves in a chat a Diary tool ran in.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const scope = require('./diary-scope.cjs');
const { createToolboxes } = require('./toolboxes.cjs');

const tmp = (t) => { const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-diary-scope-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true })); return dir; };

test('shared parity table (Node + Rust): space, chatId and tool vectors (#4222)', () => {
  const vectors = JSON.parse(fs.readFileSync(path.join(__dirname, '../contracts/diary-scope-parity.v1.vectors.json'), 'utf8'));
  assert.ok(vectors.space.length >= 50, `expected full space table, got ${vectors.space.length}`);
  for (const { input, want } of vectors.space) {
    assert.equal(scope.isDiarySpace(input), want, `space ${JSON.stringify(input)}`);
    assert.equal(scope.isDiaryScope({ spaceId: input }), want, `isDiaryScope(space) ${JSON.stringify(input)}`);
  }
  for (const { input, want } of vectors.chatId) {
    assert.equal(scope.isDiaryChatId(input), want, `chatId ${JSON.stringify(input)}`);
    assert.equal(scope.isDiaryScope({ spaceId: 'free', chatId: input }), want, `isDiaryScope(chatId) ${JSON.stringify(input)}`);
  }
  for (const { input, want } of vectors.tool) {
    assert.equal(scope.isDiaryTool(input), want, `tool ${JSON.stringify(input)}`);
  }
  for (const bad of [null, undefined, 7, {}, []]) {
    assert.equal(scope.isDiarySpace(bad), false, `non-string space ${JSON.stringify(bad)}`);
    assert.equal(scope.isDiaryChatId(bad), false, `non-string chatId ${JSON.stringify(bad)}`);
  }
});

test('isDiaryScope: the space, the Diary project by either name, or a diary chat id', () => {
  const { PROJECT_ID } = require('./diary-extras.cjs');
  for (const yes of [{ spaceId: 'diary' }, { spaceId: 'diary-extras' }, { spaceId: 'Diary' }, { spaceId: 'DIARY' }, { spaceId: 'Diary-notes' },
    { spaceId: '  Diary-notes  ' }, { spaceId: '\uFEFFDiary' }, { spaceId: 'D\u0130ARY' }, { projectId: PROJECT_ID }, { projectId: 'cowork-chat-context-diary-x' },
    { projectId: 'cowork-chat-context-DIARY_x' }, { spaceId: 'free', chatId: 'diary-abc' }, { chatId: 'Diary_abc' }]) assert.equal(scope.isDiaryScope(yes), true, JSON.stringify(yes));
  for (const no of [{}, { spaceId: 'free', chatId: 'chat-1' }, { spaceId: 'work-notes', chatId: 'chat-1' }, { spaceId: 'free', chatId: 'diaries-1' }, { projectId: 'cowork-chat-context-diaries-x' },
    { projectId: 'cowork-chat-context-chat-1' }, { projectId: 'p-diary' }, { spaceId: 7, chatId: null, projectId: 3 }]) assert.equal(scope.isDiaryScope(no), false, JSON.stringify(no));
});

test('isDiaryTool and diaryToolIn match the Rust front\'s rule on the stored transcript shape', () => {
  for (const name of ['diary_search', 'diary-read', 'Diary_append', 'diary', 'mcp__noevia_diary__search', 'noevia-diary.search', 'srv/diary_read']) assert.equal(scope.isDiaryTool(name), true, name);
  for (const name of ['diaries_search', 'search_diary', 'dia', '', undefined, 'tavily_search']) assert.equal(scope.isDiaryTool(name), false, String(name));
  assert.equal(scope.diaryToolIn([{ role: 'assistant', content: 'x', toolCalls: [{ name: 'diary_search', status: 'done' }] }]), true);
  assert.equal(scope.diaryToolIn([{ role: 'assistant', content: 'x', branches: [[{ role: 'assistant', tool_calls: [{ function: { name: 'diary_read' } }] }]] }]), true);
  assert.equal(scope.diaryToolIn([{ role: 'tool', name: 'diary_search', content: 'x' }]), true);
  assert.equal(scope.diaryToolIn([{ role: 'user', content: 'diary_search' }, { role: 'assistant', toolCalls: [{ name: 'tavily_search' }] }]), false);
  let deep = 'x'; for (let i = 0; i < 70; i++) deep = [deep];
  assert.equal(scope.diaryToolIn(deep), true, 'nesting past the limit fails closed');
});

test('the tool executor marks the chat before a Diary tool runs, and the mark outlives the transcript', async (t) => {
  const dir = tmp(t);
  const ran = [];
  const boxes = createToolboxes({ workspace: () => ({ dir }), executeMcp: async (name) => { ran.push(name); return 'ok'; } });
  const run = (name, chatKey) => boxes.executeToolCall(null, name, '{}', null, undefined, {}, { chatKey, routes: [[name, 'srv']] });
  await run('tavily_search', 'chat-1');
  assert.equal(scope.diaryMarked(dir, 'chat-1'), false, 'another tool leaves no mark');
  await run('diary_search', 'chat-1');
  assert.equal(scope.diaryMarked(dir, 'chat-1'), true);
  assert.equal(scope.diaryMarked(dir, 'chat-2'), false, 'only that chat');
  assert.equal(await scope.diaryTouched({ workspace: { dir, transcripts: { read: async () => ({ history: [] }) } }, chatId: 'chat-1', history: [] }), true);
  assert.equal(await scope.diaryTouched({ workspace: { dir, transcripts: { read: async () => ({ history: [] }) } }, chatId: 'chat-2', history: [] }), false);
  await run('mcp__noevia_diary__diary_read', 'chat-3');
  assert.equal(scope.diaryMarked(dir, 'chat-3'), true, 'a namespaced Diary tool counts');
});

test('a Diary call that stands only in the archive of a long chat still counts, and marks the chat', async (t) => {
  const dir = tmp(t);
  const line = (o) => `${JSON.stringify(o)}\n`;
  const call = { role: 'assistant', content: 'x', toolCalls: [{ name: 'diary_search', status: 'done' }] };
  const read = async () => ({ history: [{ role: 'user', content: 'later' }] });
  const touched = (chatId) => scope.diaryTouched({ workspace: { dir, transcripts: { read } }, chatId, history: [] });
  fs.writeFileSync(path.join(dir, 'history-old.archive.jsonl'), line({ role: 'user', content: 'first' }) + line(call));
  fs.writeFileSync(path.join(dir, 'history-plain.archive.jsonl'), line({ role: 'user', content: 'diary_search' }));
  fs.writeFileSync(path.join(dir, 'history-broken.archive.jsonl'), '{"role":');
  assert.equal(await touched('old'), true);
  assert.equal(scope.diaryMarked(dir, 'old'), true, 'found once, it is marked for good');
  assert.equal(await touched('plain'), false, 'the word alone is no call');
  assert.equal(await touched('broken'), true, 'an archive that cannot be read counts as yes');
  assert.equal(await touched('none'), false, 'no archive at all');
});

test('a Diary tool that cannot be marked is not run', async (t) => {
  const blocked = tmp(t);
  fs.writeFileSync(path.join(blocked, 'diary-touched'), 'not a directory');
  for (const [label, workspace] of [['mark not writable', () => ({ dir: blocked })], ['no folder', () => ({})], ['no workspace', () => null], ['workspace throws', () => { throw new Error('no scope'); }]]) {
    let ran = false;
    const boxes = createToolboxes({ workspace, executeMcp: async () => { ran = true; return 'ok'; } });
    const outcome = {};
    const text = await boxes.executeToolCall(null, 'diary_search', '{}', null, undefined, outcome, { chatKey: 'chat-1', routes: [['diary_search', 'srv']] });
    assert.equal(ran, false, label);
    assert.match(text, /^ERROR: The Diary tool was not run/, label);
    assert.equal(outcome.failed, true, label);
    assert.equal(outcome.notRun, true, label);
  }
});

test('a Diary tool run with no chat id is marked under the space, or under no key, and that is the key a turn checks', async (t) => {
  const dir = tmp(t);
  const boxes = createToolboxes({ workspace: () => ({ dir }), executeMcp: async () => 'ok' });
  const run = (chatKey) => boxes.executeToolCall(null, 'diary_search', '{}', null, undefined, {}, { chatKey, routes: [['diary_search', 'srv']] });
  const touched = (turn) => scope.diaryTouched({ workspace: { dir }, history: [], ...turn });
  assert.equal(await touched({ spaceId: 'free' }), false);
  await run('free'); // chatKey is chatId || spaceId
  assert.equal(await touched({ spaceId: 'free' }), true, 'the space the call ran in');
  assert.equal(await touched({ chatId: 'chat-9', spaceId: 'free' }), false, 'another chat of it is its own');
  assert.equal(await touched({}), false);
  await run(null);
  assert.equal(await touched({}), true, 'a call with no key at all');
  assert.equal(await scope.diaryTouched({ workspace: {}, history: [], chatId: 'chat-9' }), true, 'no folder to read the mark from fails closed');
});

test('invisible strip matches full Unicode Default_Ignorable_Code_Point over every scalar value (#4249)', () => {
  const re = /^\p{Default_Ignorable_Code_Point}$/u;
  let stripped = 0;
  for (let cp = 0; cp <= 0x10FFFF; cp++) {
    if (cp >= 0xD800 && cp <= 0xDFFF) continue;
    const ch = String.fromCodePoint(cp);
    const want = re.test(ch);
    const got = scope.normaliseDiaryId(`d${ch}iary`) === 'diary';
    assert.equal(got, want, `U+${cp.toString(16).toUpperCase()}`);
    if (got) stripped++;
  }
  assert.equal(stripped, 4174, 'exact Default_Ignorable_Code_Point count');
});

test('tools-mode.cjs routes diary_ checks through shared isDiaryTool helper (#4249)', () => {
  const tm = require('./tools-mode.cjs');
  const variants = [
    'Diary_search',
    '\u202Adiary_read',
    '\u2066diary_search',
    'D\uFE0Fiary_read',
    '\u061Cdiary_read',
    '\u{E0001}diary_search',
    '\u3164diary_read',
    '\u17B4diary_read',
    'mcp__noevia_diary__search',
  ];
  for (const name of variants) {
    assert.equal(tm.webOpenOnNode('auto', 'tell me more', ['search the web for news', { tool: name }], false, () => 'public'), false, `webOpenOnNode stops on ${JSON.stringify(name)}`);
    assert.deepEqual(tm.carriedPublicBoxes({ history: [{ role: 'tool', name }], boxes: [] }), ['diary'], `carriedPublicBoxes marks diary for ${JSON.stringify(name)}`);
  }
  assert.equal(tm.webOpenOnNode('auto', 'tell me more', ['search the web for news', { tool: 'wikipedia_search' }], false, () => 'public'), true, 'control: public tool carries web');
});
