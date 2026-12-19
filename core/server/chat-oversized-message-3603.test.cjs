'use strict';
// #3603 (live, PB53): one message of about 600,000 characters made no model call but was refused with the old
// "still too full" text, the refused message counted in the chat's meter (100% full), and every later turn of the
// chat failed. Core now refuses it with noevia-rs#1018's wording, saves no meter for it, and leaves the unanswered
// message out of later turns. Synthetic fixtures only; no model is loaded.

const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path'), os = require('node:os');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const context = require('./chat-context.cjs');

const HUGE = 'lorem ipsum '.repeat(50000);
const NEXT = 'Reply with just two words: HARBOR FOG.';

function harness(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-oversized-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const requests = [];
  const fetch = async (url, init) => {
    requests.push({ url: String(url), body: JSON.parse(init.body) });
    return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'HARBOR FOG' } }] }) + '\n\n'); })() };
  };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {} }, crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange: () => async () => 'unused',
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [] }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: async () => ({ supported: false, reason: 'synthetic' }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({}) },
    resolveTools: () => ({ tools: [], dropped: [] }), isWriteTool: () => false,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [], grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, recordUsage() {}, recordToolUse() {}, executeToolCall: async () => 'unused', awaitApproval: async () => 'deny',
  });
  const turn = async (message, history, extra = {}) => {
    const events = [], res = new EventEmitter();
    res.writeHead = () => {}; res.write = (line) => events.push(JSON.parse(line.slice(6))); res.end = () => { res.writableEnded = true; res.emit('finish'); };
    await handleChat({}, res, { projectId: 'fixture-project', chatId: 'fixture-chat', message, history, ...extra });
    return events;
  };
  return { dir, requests, turn };
}

const meterShare = (meter) => meter.used / meter.limit;

test('#3603: an oversized first message is refused by name, with no model call and no meter saved', async (t) => {
  const { dir, requests, turn } = harness(t);
  const events = await turn(HUGE, []);
  const errors = events.filter((e) => e.type === 'error');
  assert.equal(errors.length, 1);
  assert.equal(errors[0].code, 'message_too_long');
  assert.match(errors[0].text, /^This message is too long for the loaded model: it is about 200,0\d\d tokens, and answer-model has a 32,768-token context/);
  assert.match(errors[0].text, /No inference call was made\.$/);
  assert.equal(requests.length, 0, 'no model call');
  assert.ok(!events.some((e) => e.type === 'done' || e.type === 'context'), 'neither an answer nor a meter is sent');
  assert.equal(context.read(dir, 'fixture-chat').meter, undefined, 'the refused message is not in the stored meter');
});

test('#3603: the next normal message in that chat is answered and the meter does not count the refused one', async (t) => {
  const { dir, requests, turn } = harness(t);
  await turn(HUGE, []);
  // The client's history after the refusal: the message, without the failed reply (it never replays one).
  const events = await turn(NEXT, [{ role: 'user', content: HUGE }]);
  assert.deepEqual(events.filter((e) => e.type === 'error'), []);
  assert.ok(events.some((e) => e.type === 'done'), 'the reply completes');
  assert.equal(requests.length, 1, 'one model call: the answer, no summary of the refused message');
  const sent = requests[0].body.messages.filter((m) => m.role !== 'system');
  assert.deepEqual(sent.map((m) => m.role), ['user'], 'neither the refused message nor a stand-in reply for it');
  assert.ok(sent[0].content.includes(NEXT) && !sent[0].content.includes('lorem'));
  const meter = context.read(dir, 'fixture-chat').meter;
  assert.ok(meterShare(meter) < 0.1, `meter ${meter.used}/${meter.limit}`);
  assert.equal(meter.historyCount, 1);
});

test('#3603: a failed turn saved with its sentence leaves the refused message out the same way', async (t) => {
  const { requests, turn } = harness(t);
  const [refusal] = (await turn(HUGE, [])).filter((e) => e.type === 'error');
  const events = await turn(NEXT, [
    { role: 'user', content: 'Name one synthetic harbour.' }, { role: 'assistant', content: 'Quay Seven.' },
    { role: 'user', content: HUGE }, { role: 'assistant', content: '', failure: refusal.text },
  ]);
  assert.ok(events.some((e) => e.type === 'done'));
  const sent = requests[0].body.messages.filter((m) => m.role !== 'system');
  assert.deepEqual(sent.map((m) => m.role), ['user', 'assistant', 'user']);
  assert.equal(sent[1].content, 'Quay Seven.', 'the earlier exchange stays');
});

test('#3603: an oversized message after earlier exchanges is refused before any summary call', async (t) => {
  const { requests, turn } = harness(t);
  const history = [];
  for (let i = 0; i < 4; i += 1) history.push({ role: 'user', content: `Synthetic question ${i}. ${'filler '.repeat(400)}` }, { role: 'assistant', content: `Synthetic answer ${i}.` });
  const events = await turn(HUGE, history);
  assert.equal(events.find((e) => e.type === 'error').code, 'message_too_long');
  assert.equal(requests.length, 0);
});

test('#3603: Compact on a chat that ends in a refused message does not count it', async (t) => {
  const { dir, turn } = harness(t);
  await turn('', [{ role: 'user', content: HUGE }], { compactOnly: true });
  const meter = context.read(dir, 'fixture-chat').meter;
  assert.ok(!meter || meterShare(meter) < 0.1, `meter ${meter?.used}/${meter?.limit}`);
});

test('#3603: a large message that was answered is not dropped from the chat', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-oversized-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const answered = [{ role: 'user', content: 'x '.repeat(60000) }, { role: 'assistant', content: 'Read it.' }, { role: 'user', content: NEXT }];
  const outcome = await context.prepare({ dir, id: 'answered', messages: answered, tools: [], limit: 32768, limitSource: 'test', model: 'synthetic-32k',
    unansweredNote: 'NOTE', summarize: async () => 'A synthetic summary.' }).then(() => 'prepared', (e) => e.message);
  assert.match(outcome, /One message is too large to compact safely|will not fit/, 'unchanged: it is real history, not a refused turn');
});

test('#3627: a 600k-character message gets the refusal and closes the HTTP response promptly', async (t) => {
  const { requests, turn } = harness(t);
  assert.equal(HUGE.length, 600000);
  const started = Date.now();
  const events = await turn(HUGE, []);
  const elapsedMs = Date.now() - started;
  const errors = events.filter((e) => e.type === 'error');
  assert.equal(errors.length, 1);
  assert.equal(errors[0].code, 'message_too_long');
  assert.equal(requests.length, 0, 'no model call');
  assert.ok(elapsedMs < 5000, `600k refusal should finish in <5s, took ${elapsedMs}ms`);
});
