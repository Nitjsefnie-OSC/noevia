'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// #679: reloading the page mid-reply dropped the whole turn. The client now saves the user message
// as the turn starts; when the client disconnects before the reply ends, the server appends the
// reply as stopped, keeping any write that ran. A pending approval never runs and is not recorded
// as declined. The real chat loop (createChatHandler) with a scripted synthetic model, synthetic
// tools and a temporary workspace only.
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path'), os = require('node:os');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const { createApprovals } = require('../tests/server/approvals-reference.cjs');
const { createTurnRecord, saveInterruptedTurn } = require('./chat-interrupted-turn.cjs');

const TARGET = 'noevia projects/Synthetic/Text/qa-679.md';
const APPEND = { name: 'qa-679.md', text: '\nZusatz: 3' };
const sse = (obj) => Buffer.from(`data: ${JSON.stringify(obj)}\n\n`);
const say = (text) => sse({ choices: [{ delta: { content: text } }] });
const think = (text) => sse({ choices: [{ delta: { reasoning_content: text } }] });
const toolCall = (name, args, id) => sse({ choices: [{ delta: { tool_calls: [{ index: 0, id, function: { name, arguments: JSON.stringify(args) } }] } }] });
const DISCONNECT = Symbol('disconnect');
const tick = () => new Promise((r) => setImmediate(r));

// sbstndalton/noevia#1071 slice 4: the transcript is written by the Rust store; here its in-process
// stand-in (tests/server/project-store-server.cjs), with the same append-if-last rule.
const { localTranscripts } = require('../tests/server/project-store-server.cjs');
function workspaceAt(dir, userId) {
  return { userId, dir, assetDir: () => '/synthetic-only', historyPath: (id) => path.join(dir, `history-${String(id).replace(/[^a-zA-Z0-9_-]/g, '')}.json`), transcripts: localTranscripts(dir) };
}
const readStored = (ws, id) => { try { return JSON.parse(fs.readFileSync(ws.historyPath(id), 'utf8')).history; } catch { return null; } };
const store = (ws, id, history) => fs.writeFileSync(ws.historyPath(id), JSON.stringify({ history }));

/** One handler. Each scripted model turn is a list of chunks; DISCONNECT in it closes the client
 *  connection at that point (the stream then ends the way an aborted fetch does). */
function harness(t, { approvals = createApprovals(), onPending = null, workspaces = null, openApproval = undefined, grants = null, execute = null, writeTarget = null } = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-679-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.mkdirSync(path.join(root, 'a')); fs.mkdirSync(path.join(root, 'b'));
  const a = workspaceAt(path.join(root, 'a'), 'synthetic-user-a'), b = workspaceAt(path.join(root, 'b'), 'synthetic-user-b');
  const state = { turns: [], requests: [], executed: [], res: null, workspaceCalls: 0 };
  const disconnect = () => { state.res.emit('close'); };
  const fetch = async (_url, init) => {
    state.requests.push(JSON.parse(init.body));
    const chunks = state.turns.shift() || [say('SYNTHETIC-DONE')];
    return { ok: true, body: (async function* () {
      for (const chunk of chunks) {
        if (chunk === DISCONNECT) { disconnect(); await tick(); }
        if (init.signal?.aborted) throw Object.assign(new Error('aborted'), { name: 'AbortError' });
        if (chunk !== DISCONNECT) yield chunk;
      }
    })() };
  };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'),
    authService: { audit() {}, diaryEnabled: () => true },
    crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 40, STORED_HISTORY_CAP: 5000, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    // Tenant pinning: the first call is the requesting account (a); anything later would be b.
    currentWorkspace: () => (workspaces ? workspaces(state.workspaceCalls++, a, b) : a),
    getProject: () => ({ id: 'synthetic-project', model: 'answer-model', assets: [] }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid' }),
    providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true,
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [],
    CONNECTOR_BOXES: new Set(['gdrive']), connectedBoxes: () => [],
    toolPolicy: { mode: (_user, _name, write) => (write ? 'ask' : 'allow') },
    requestScope: { getStore: () => ({ workspace: { userId: 'synthetic-user-a' } }) },
    resolveTools: () => ({ tools: ['synthetic_append', 'synthetic_read'].map((name) => ({ type: 'function', function: { name, parameters: { type: 'object' } } })), dropped: [] }),
    isWriteTool: (name) => name === 'synthetic_append',
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: (text) => ({ text: String(text) }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [],
    executeToolCall: execute || (async (_p, name, args) => { state.executed.push({ name, args: JSON.parse(args) }); return name === 'synthetic_read' ? 'Zahl: 1' : `Appended 10 chars to "${TARGET}".`; }),
    grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false,
    awaitApproval: (card) => { const p = approvals.awaitApproval(card); if (onPending) onPending(card, state, disconnect); return p; },
    ...(openApproval ? { openApproval } : {}),
    ...(grants ? { chatWideApproved: grants.check, redeemChatGrant: grants.redeem, revokeChatGrant: grants.revoke } : {}),
    recordUsage() {}, recordToolUse() {},
    writeTargetFor: async (name) => { if (writeTarget) await writeTarget(name, state); return name === 'synthetic_append' ? { target: TARGET } : null; },
  });
  async function send(body) {
    const events = [], res = new EventEmitter();
    state.res = res;
    res.writeHead = () => {}; res.write = (line) => { if (line.startsWith('data: ')) events.push(JSON.parse(line.slice(6))); };
    res.end = () => { res.writableEnded = true; res.emit('finish'); };
    await handleChat({}, res, { projectId: 'synthetic-project', spaceId: 'synthetic-project', chatId: 'chat-679', ...body }, { user: { id: 'synthetic-user-a' } });
    return events;
  }
  return { state, send, a, b, approvals };
}

const USER = { role: 'user', content: 'Write a four-line poem about tea.' };

test('a reload mid-reply keeps the user message and the partial reply (no write involved)', async (t) => {
  const h = harness(t);
  store(h.a, 'chat-679', [USER]); // saved by the client as the turn started
  h.state.turns.push([say('Steam rises slowly,'), say(' amber'), DISCONNECT, say(' never seen')]);
  const events = await h.send({ message: USER.content });
  assert.equal(events.some((e) => e.type === 'done'), false, 'the stream never finished');
  const history = readStored(h.a, 'chat-679');
  assert.equal(history.length, 2, JSON.stringify(history));
  assert.deepEqual(history[0], USER, 'the user message stays exactly as the client saved it');
  assert.equal(history[1].role, 'assistant');
  assert.equal(history[1].content, 'Steam rises slowly, amber', 'the text streamed before the disconnect, nothing after');
  assert.equal(history[1].paused, undefined, 'no change note without a change');
  assert.equal(history[1].toolCalls, undefined);
});

test('a reload while the model is still thinking keeps the thinking as an interrupted turn (#1507)', async (t) => {
  const h = harness(t);
  store(h.a, 'chat-679', [{ role: 'user', content: 'earlier' }, { role: 'assistant', content: 'earlier answer' }, USER]);
  h.state.turns.push([think('Let me consider'), DISCONNECT]);
  await h.send({ message: USER.content });
  const history = readStored(h.a, 'chat-679');
  assert.equal(history.length, 4);
  assert.deepEqual(history.slice(0, 3).map((e) => e.content), ['earlier', 'earlier answer', USER.content]);
  // #1507 changed this: the thinking written before the reload is kept (it is what the person saw),
  // marked interrupted, so the reply is offered for Retry instead of reading as an empty "Stopped".
  assert.deepEqual({ role: history[3].role, content: history[3].content, model: history[3].model, reasoning: history[3].reasoning, interrupted: history[3].interrupted },
    { role: 'assistant', content: '', model: 'Stopped', reasoning: 'Let me consider', interrupted: true }, 'an interrupted turn keeps its thinking (#1507), still under the Stopped sender (#634)');
});

test('a reload after an approved write keeps its applied record and the "1 change was saved" note', async (t) => {
  const h = harness(t, { onPending: (card, _state) => { setImmediate(() => h.approvals.pendingApprovals.get(card.id).decide('approve')); } });
  store(h.a, 'chat-679', [{ role: 'user', content: 'Append "Zusatz: 3" to qa-679.md.' }]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('Done: the line'), DISCONNECT, say(' was added.')]);
  await h.send({ message: 'Append "Zusatz: 3" to qa-679.md.' });
  assert.equal(h.state.executed.length, 1, 'the approved write ran once');
  const history = readStored(h.a, 'chat-679');
  assert.equal(history.length, 2, JSON.stringify(history));
  const reply = history[1];
  assert.equal(reply.content, 'Done: the line');
  assert.equal(reply.toolCalls.length, 1);
  assert.deepEqual({ name: reply.toolCalls[0].name, status: reply.toolCalls[0].status, applied: reply.toolCalls[0].applied, target: reply.toolCalls[0].target },
    { name: 'synthetic_append', status: 'done', applied: true, target: TARGET });
  assert.equal(reply.toolCalls[0].args, JSON.stringify(APPEND), 'the arguments are kept, so the next turn is told this exact change is done');
  assert.deepEqual(reply.paused, { reason: 'stopped', applied: 1 });
});

// sbstndalton/noevia#2952 (the Node turn's half of #2936 / #2490): a client that leaves while an approval card is
// open no longer withdraws the card. The turn waits on for the question's own timeout; an approval given from a
// reloaded or second tab runs that one call if the turn's user message is still the transcript's last entry and
// no newer turn started in the chat, and the turn then ends as one its client left. Before #2952 the card was
// withdrawn at once (#679) and each of the "card stays" cases below failed.
const ASK = { role: 'user', content: 'Append it.' };
/** A turn whose client leaves as soon as its card is open; `then(card, h)` runs 20 ms later, the card still open. */
function leftAtCard(t, { then = () => {}, options = {} } = {}) {
  const seen = { id: null, openAfterLeaving: null, waits: 0 };
  const h = harness(t, { ...options, onPending: (card, state, disconnect) => {
    seen.id = card.id;
    state.res.on('noevia:card-wait', () => { seen.waits += 1; });
    setImmediate(() => {
      disconnect();
      setTimeout(() => { seen.openAfterLeaving = h.approvals.pendingApprovals?.has(card.id); then(card, h); }, 20);
    });
  } });
  store(h.a, 'chat-679', [ASK]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('never requested')]);
  return { h, seen };
}
const decideLater = (decision) => (card, h) => h.approvals.pendingApprovals.get(card.id).decide(decision);

test('#2952: a reload while an approval card is open keeps the card; approved afterwards, the write runs exactly once and the turn ends', async (t) => {
  const { h, seen } = leftAtCard(t, { then: decideLater('approve') });
  const events = await h.send({ message: ASK.content });
  assert.equal(seen.openAfterLeaving, true, 'the card is still open after the client left');
  assert.equal(seen.waits, 1, 'the turn said once that it waits on without its client');
  assert.equal(h.state.executed.length, 1, 'the approved write ran exactly once');
  assert.equal(h.state.requests.length, 1, 'the model is asked nothing more after the call');
  assert.equal(h.approvals.pendingApprovals.has(seen.id), false, 'the answer was consumed: a second one has nothing to approve');
  assert.equal(events.some((e) => e.type === 'tool_result' || e.type === 'done'), false, 'nothing is written to the client that left');
  const history = readStored(h.a, 'chat-679');
  assert.equal(history.length, 2, JSON.stringify(history));
  const call = history[1].toolCalls[0];
  assert.deepEqual({ status: call.status, applied: call.applied, target: call.target }, { status: 'done', applied: true, target: TARGET }, 'the kept reply has the call with its result');
  assert.match(call.result, /^Appended 10 chars/);
  assert.deepEqual(history[1].paused, { reason: 'stopped', applied: 1 }, 'kept as a reply its client left, with the "1 change was saved" note');
  assert.equal(history[1].interrupted, true);
});

test('#2952: declined after the client left: the write does not run and the turn ends as stopped', async (t) => {
  const { h, seen } = leftAtCard(t, { then: decideLater('deny') });
  await h.send({ message: ASK.content });
  assert.equal(seen.openAfterLeaving, true);
  assert.equal(h.state.executed.length, 0);
  assert.equal(h.state.requests.length, 1, 'no further model round');
  const history = readStored(h.a, 'chat-679');
  assert.equal(history.length, 2);
  assert.equal(history[1].toolCalls[0].status, 'stopped');
  assert.equal(history[1].toolCalls[0].applied, undefined);
  assert.equal(history[1].paused, undefined, 'nothing was saved, so no change note');
  assert.equal(history[1].model, 'Stopped');
});

test('#2952: nobody answers after the client left: the card is withdrawn at the question\'s own timeout and nothing runs', async (t) => {
  const { h, seen } = leftAtCard(t, { options: { approvals: createApprovals({ timeoutMs: 150 }) } });
  const started = Date.now();
  await h.send({ message: ASK.content });
  assert.equal(seen.openAfterLeaving, true, 'still open 20 ms after the client left');
  assert.ok(Date.now() - started >= 140, 'the turn waited for the question\'s timeout');
  assert.equal(h.approvals.pendingApprovals.has(seen.id), false, 'the approval is gone: a late Allow has nothing to approve');
  assert.equal(h.state.executed.length, 0, 'the pending write did not run');
  assert.equal(h.state.requests.length, 1, 'no further model round after the disconnect');
  const history = readStored(h.a, 'chat-679');
  assert.equal(history.length, 2);
  const call = history[1].toolCalls[0];
  assert.equal(call.status, 'stopped', 'shown as stopped, not declined and not pending');
  assert.equal(call.applied, undefined);
  assert.equal(call.approvalId, undefined, 'no dead approval card is stored');
  assert.match(call.result, /stopped before synthetic_append was approved, so it was not run/);
  assert.equal(history[1].paused, undefined, 'nothing was saved, so no change note');
  assert.equal(history[1].model, 'Stopped');
});

test('#2952: an approval after the transcript moved on is stale: the call is not run (a newer message, the same text sent again, or the tab\'s own stopped reply)', async (t) => {
  const cases = {
    'a newer user message': [ASK, { role: 'user', content: 'Something else.' }],
    'the same text sent again': [ASK, { role: 'assistant', content: 'No.' }, ASK],
    'the same text appended directly': [ASK, ASK],
    // Stop pressed in the tab: its request is dropped like a closed tab's, and the tab saves its own stopped reply.
    'Stop pressed, the tab saved its stopped reply': [ASK, { role: 'assistant', content: '', model: 'Stopped' }],
    'the transcript is gone': null,
  };
  for (const [name, later] of Object.entries(cases)) {
    const { h, seen } = leftAtCard(t, { then: (card, hh) => {
      if (later) store(hh.a, 'chat-679', later); else fs.rmSync(hh.a.historyPath('chat-679'), { force: true });
      hh.approvals.pendingApprovals.get(card.id).decide('approve');
    } });
    await h.send({ message: ASK.content });
    assert.equal(seen.openAfterLeaving, true, name);
    assert.equal(h.state.executed.length, 0, `${name}: the call is not run`);
    assert.equal(h.state.requests.length, 1, `${name}: no further model round`);
    const history = readStored(h.a, 'chat-679');
    if (!later) assert.equal(history, null, `${name}: nothing is written back`);
    else if (later.at(-1) !== ASK) assert.deepEqual(history, later, `${name}: the transcript is left as it was`);
    else assert.equal(history.at(-1).toolCalls[0].status, 'stopped', `${name}: kept as stopped, never as done`);
  }
});

// Review of noevia-core#406: the approval is accepted before the turn's own asynchronous target and permission
// re-checks, and the card's watcher ends with the answer. Whatever happens in the chat during those awaits must
// still stop the call: the position, the newest-turn mark and the deleted-chat list are read again right before dispatch.
test('#2952: the chat changes after the late approval was accepted, during the target re-check: the call is not run', async (t) => {
  const races = {
    'a newer message is saved': (hh) => { store(hh.a, 'chat-679', [ASK, { role: 'user', content: 'Something else.' }]); },
    'the chat is deleted': (hh) => { require('./chat-lists.cjs').addTombstone(hh.a.dir, 'chat-679'); },
    // A retry from the reloaded tab: the transcript is unchanged, only the turn mark tells.
    'a newer turn starts and finishes': async (hh) => { assert.equal((await hh.send({ message: ASK.content })).at(-1).type, 'done'); },
    'nothing (control)': null,
  };
  for (const [name, race] of Object.entries(races)) {
    let approved = false, raced = 0;
    const { h, seen } = leftAtCard(t, {
      then: (card, hh) => { approved = true; hh.approvals.pendingApprovals.get(card.id).decide('approve'); },
      options: { writeTarget: async (tool) => {
        if (!approved || tool !== 'synthetic_append' || raced++) return;
        if (race) await race(h);
      } },
    });
    if (race && name.startsWith('a newer turn')) h.state.turns.splice(1, 1, [say('A new answer.')]);
    await h.send({ message: ASK.content });
    assert.equal(seen.openAfterLeaving, true, name);
    assert.ok(raced >= 1, `${name}: the target was re-checked after the approval`);
    if (!race) { assert.equal(h.state.executed.length, 1, 'control: the approved call runs once'); continue; }
    assert.equal(h.state.executed.length, 0, `${name}: the call is not run`);
    const history = readStored(h.a, 'chat-679');
    if (name === 'a newer message is saved') assert.equal(history.length, 2, `${name}: the transcript is left as it was`);
  }
});

test('#2952: a newer turn in the chat makes the older turn\'s card stale, whatever the transcript says', async (t) => {
  let first = null, firstRes = null;
  const h = harness(t, { onPending: (card, state) => { if (!first) { first = card; firstRes = state.res; } } });
  store(h.a, 'chat-679', [ASK]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')]);
  const older = h.send({ message: ASK.content });
  for (let i = 0; i < 200 && !first; i++) await new Promise((r) => setTimeout(r, 5));
  firstRes.emit('close'); // the tab reloads while the card is open
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(h.approvals.pendingApprovals.has(first.id), true, 'the card is still open');
  // The reloaded tab sends again (a retry: the transcript is unchanged), and that turn finishes.
  h.state.turns.push([say('A new answer.')]);
  const newer = await h.send({ message: ASK.content });
  assert.equal(newer.at(-1).type, 'done');
  h.approvals.pendingApprovals.get(first.id).decide('approve');
  await older;
  assert.equal(h.state.executed.length, 0, 'the older turn\'s call is not run');
});

test('#2952: a chat deleted while its card waits without a client ends the wait; nothing runs', async (t) => {
  const { h, seen } = leftAtCard(t, { then: (_card, hh) => { require('./chat-lists.cjs').addTombstone(hh.a.dir, 'chat-679'); } });
  const started = Date.now();
  await h.send({ message: ASK.content });
  assert.ok(Date.now() - started < 10000, 'long before the question\'s five minutes');
  assert.equal(h.approvals.pendingApprovals.has(seen.id), false, 'the card is withdrawn');
  assert.equal(h.state.executed.length, 0);
  assert.ok(!(readStored(h.a, 'chat-679') || []).some((e) => e && e.role === 'assistant'), 'a deleted chat is not written back');
});

test('#2952: a turn that keeps no record (no chat id) still withdraws its card the moment the client leaves', async (t) => {
  let approvalId = null;
  const h = harness(t, { onPending: (card, _state, disconnect) => { approvalId = card.id; setImmediate(disconnect); } });
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('never requested')]);
  const started = Date.now();
  await h.send({ message: ASK.content, chatId: undefined });
  assert.ok(Date.now() - started < 2000);
  assert.equal(h.approvals.pendingApprovals.has(approvalId), false, 'the approval is gone: a late Allow has nothing to approve');
  assert.equal(h.state.executed.length, 0, 'the pending write did not run');
  assert.equal(h.state.requests.length, 1);
});

test('#2952: a client that leaves while no card is open stops the turn at once, as before; a card answered in the tab is unchanged', async (t) => {
  const h = harness(t, { onPending: (card) => { setImmediate(() => h.approvals.pendingApprovals.get(card.id).decide('approve')); } });
  store(h.a, 'chat-679', [ASK]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('Done: the line'), DISCONNECT, say(' was added.')]);
  const events = await h.send({ message: ASK.content });
  assert.equal(h.state.executed.length, 1);
  assert.equal(h.state.requests.length, 2, 'with the client there, the turn goes on to the next model round');
  assert.ok(events.some((e) => e.type === 'tool_result' && e.applied === true), 'the result reached the client');
  assert.equal(events.some((e) => e.type === 'done'), false, 'then the client left mid-text and the turn stopped');
  assert.equal(readStored(h.a, 'chat-679')[1].content, 'Done: the line');
});

// Port contract S9: the same rules through the Rust front's approval registry (a loopback stand-in for its
// /v1/approvals ops). Since #2952 the turn keeps its wait after the client leaves, so the front keeps the question,
// with what the card shows, and lists it for the owner's reloaded or second tab (GET /api/tool-approvals?chat=).
async function registryHarness(t, onLeft, storeOptions = {}) {
  const { startFakeApprovalStore } = require('../tests/server/fake-approval-store.cjs');
  const fake = await startFakeApprovalStore(storeOptions);
  t.after(() => fake.close());
  const client = require('./project-store-client.cjs').createClient({ port: fake.port, token: fake.token });
  const registry = require('./rust-approval-registry.cjs').createApprovalRegistry({ approvals: client.approvals });
  const seen = { id: null };
  const h = harness(t, {
    approvals: registry, openApproval: registry.openApproval,
    onPending: (card, _state, disconnect) => { seen.id = card.id; setTimeout(() => { disconnect(); setTimeout(() => onLeft(fake, card.id), 50); }, 50); },
  });
  store(h.a, 'chat-679', [ASK]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('never requested')]);
  return { h, fake, seen };
}

test('S9 #2952: a reload while a registry approval card is open: the wait is kept, the card is listed with its content, and Allow from another tab runs it once', async (t) => {
  const at = {};
  const { h, fake, seen } = await registryHarness(t, (store_, id) => {
    at.dropped = [...store_.dropped];
    at.listed = store_.listed('synthetic-user-a', 'chat-679');
    at.others = store_.listed('synthetic-user-b', 'chat-679');
    at.first = store_.answer('synthetic-user-a', id, { outcome: 'approve' });
    at.second = store_.answer('synthetic-user-a', id, { outcome: 'approve' });
  });
  const events = await h.send({ message: ASK.content });
  const pending = events.find((e) => e.type === 'tool_pending');
  assert.equal(pending.id, seen.id);
  const opened = fake.seen.find((s) => s.op === 'open');
  assert.deepEqual({ id: opened.body.id, user: opened.body.user, kind: opened.body.kind, chat: opened.body.chat },
    { id: seen.id, user: 'synthetic-user-a', kind: 'write', chat: 'chat-679' }, 'opened at the front before the card was shown');
  assert.ok(fake.seen.indexOf(opened) < fake.seen.findIndex((s) => s.op === 'wait'));
  assert.deepEqual(at.dropped, [], 'the wait was not dropped when the client left');
  // The listing a reloaded tab reads: the same shape the web client reads for the front's own turns (#2936).
  const { type: _type, ...card } = pending;
  assert.deepEqual(at.listed, [{ id: seen.id, kind: 'write', once: false, card }], 'listed for its owner with what the card shows');
  assert.deepEqual({ id: card.id, name: card.name, args: card.args, target: card.target }, { id: seen.id, name: 'synthetic_append', args: JSON.stringify(APPEND), target: TARGET });
  assert.equal(JSON.stringify(card).includes('canonicalChatId'), false, 'never the binding');
  assert.deepEqual(at.others, [], 'never listed for another account');
  assert.equal(at.first, true, 'Allow from the other tab is taken');
  assert.equal(at.second, false, 'a second answer has nothing to approve');
  assert.equal(h.state.executed.length, 1, 'the write ran exactly once');
  assert.equal(h.state.requests.length, 1, 'no further model round');
  assert.equal(fake.seen.some((s) => s.op === 'cancel'), false);
  const call = readStored(h.a, 'chat-679')[1].toolCalls[0];
  assert.deepEqual({ status: call.status, applied: call.applied }, { status: 'done', applied: true });
});

test('S9 #2952: the registry\'s timeout after the client left: stopped, not declined; and a turn without a record still drops its wait', async (t) => {
  const { h, fake, seen } = await registryHarness(t, (store_, id) => { store_.answer('synthetic-user-a', id, { outcome: 'timeout' }); });
  await h.send({ message: ASK.content });
  assert.deepEqual(fake.dropped, []);
  assert.equal(fake.listed('synthetic-user-a', 'chat-679').length, 0, 'nothing left listed');
  assert.equal(h.state.executed.length, 0, 'the pending write did not run');
  const call = readStored(h.a, 'chat-679')[1].toolCalls[0];
  assert.equal(call.status, 'stopped', 'shown as stopped, not declined');
  assert.match(call.result, /stopped before synthetic_append was approved, so it was not run/);
  assert.ok(seen.id);

  // #679, unchanged for a turn with no transcript to check a late answer against: the wait is dropped and the front withdraws the question.
  const bare = await registryHarness(t, () => {});
  fs.rmSync(bare.h.a.historyPath('chat-679'), { force: true });
  await bare.h.send({ message: ASK.content, chatId: undefined });
  for (let i = 0; i < 100 && !bare.fake.dropped.includes(bare.seen.id); i++) await new Promise((r) => setTimeout(r, 10));
  assert.deepEqual(bare.fake.dropped, [bare.seen.id], 'the wait was dropped when the client left');
  assert.equal(bare.fake.answer('synthetic-user-a', bare.seen.id, { outcome: 'approve' }), false, 'a late Allow has nothing to approve');
  assert.equal(bare.h.state.executed.length, 0);
});

// The pairing with a front that does not keep card content yet (its /v1/approvals/open ignores `card`): no other tab
// could show the card, so the turn behaves exactly as before #2952 (#679).
test('S9 #2952: with a front that does not keep the card, a reload while the card is open still withdraws it: stopped, not declined', async (t) => {
  const { h, fake, seen } = await registryHarness(t, () => {}, { keepsCards: false });
  const events = await h.send({ message: ASK.content });
  assert.equal(events.find((e) => e.type === 'tool_pending').id, seen.id);
  assert.ok('card' in fake.seen.find((s) => s.op === 'open').body, 'the card was offered');
  for (let i = 0; i < 100 && !fake.dropped.includes(seen.id); i++) await new Promise((r) => setTimeout(r, 10));
  assert.deepEqual(fake.dropped, [seen.id], 'the wait was dropped when the client left');
  assert.equal(fake.answer('synthetic-user-a', seen.id, { outcome: 'approve' }), false, 'a late Allow has nothing to approve');
  assert.equal(h.state.executed.length, 0, 'the pending write did not run');
  const call = readStored(h.a, 'chat-679')[1].toolCalls[0];
  assert.equal(call.status, 'stopped', 'shown as stopped, not declined');
  assert.match(call.result, /stopped before synthetic_append was approved, so it was not run/);
});

test('S9: a registry that cannot be asked leaves the write not run and the card never shown', async (t) => {
  const h = harness(t, { openApproval: async () => false, onPending: () => assert.fail('no card without an open question') });
  store(h.a, 'chat-679', [{ role: 'user', content: 'Append it.' }]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('Could not ask.')]);
  const events = await h.send({ message: 'Append it.' });
  assert.equal(events.some((e) => e.type === 'tool_pending'), false);
  assert.equal(h.state.executed.length, 0);
  const result = events.find((e) => e.type === 'tool_result');
  assert.equal(result.notRun, true);
  assert.equal(result.declined, undefined, 'not reported as the person declining');
  assert.match(result.text, /approval for synthetic_append could not be asked, so it was not run/);
});

// Re-review 1ed3a14: a write that uses a chat-wide grant runs only if the front redeems its ticket
// just before dispatch. Every grant check here answers true, as a granted:true already produced and
// in flight would; the front's redeem answer stands for a move, a delete or a failed move ordered
// before it (noevia-rs tests/tool_approvals.rs pins the front's side of each).
function grantTurn(t, redeem) {
  const log = [];
  const grants = {
    check: async () => { log.push('check'); return Object.freeze({ ticket: 'synthetic-ticket', epoch: 0 }); },
    redeem: async (...args) => { log.push('redeem'); return redeem(...args); },
    revoke: async () => { log.push('revoke'); return true; },
  };
  const h = harness(t, { grants, onPending: () => assert.fail('a granted write shows no card') });
  store(h.a, 'chat-679', [{ role: 'user', content: 'Append it.' }]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('Done.')]);
  return { h, log };
}
for (const why of ['a front move', 'a front delete', 'a failed front move']) {
  test(`S9: ${why} revoking while granted:true is in flight: the redeem is refused and the write never runs`, async (t) => {
    const { h, log } = grantTurn(t, async () => false);
    const events = await h.send({ message: 'Append it.' });
    assert.equal(h.state.executed.length, 0, 'not run');
    assert.deepEqual(log, ['check', 'redeem', 'revoke']);
    assert.match(events.find((e) => e.type === 'tool_result').text, /permission target changed after approval; the tool was not run/);
  });
}
test('S9: a front unreachable at redeem: not run, and not a decline', async (t) => {
  const { h } = grantTurn(t, async () => 'unavailable');
  const events = await h.send({ message: 'Append it.' });
  assert.equal(h.state.executed.length, 0);
  const result = events.find((e) => e.type === 'tool_result');
  assert.equal(result.notRun, true);
  assert.equal(result.declined, undefined);
  assert.match(result.text, /permission for synthetic_append could not be checked, so it was not run/);
});
test('S9: a redeemed grant runs the write once, with its ticket, right after the redeem', async (t) => {
  let seen = null;
  const { h, log } = grantTurn(t, async (user, chat, scope, binding, grant) => {
    seen = { user, chat, scope, ticket: grant.ticket, binding: !!binding };
    return { open: () => { log.push('open'); return true; }, started: () => log.push(`started after ${h.state.executed.length}`) };
  });
  const execute = h.state.executed;
  await h.send({ message: 'Append it.' });
  assert.equal(execute.length, 1);
  assert.deepEqual(seen, { user: 'synthetic-user-a', chat: 'chat-679', scope: seen.scope, ticket: 'synthetic-ticket', binding: true });
  assert.deepEqual(log, ['check', 'redeem', 'open', 'started after 1']);
});
test('S9: a bare true from the redeem (no dispatch fence) is not an approval', async (t) => {
  const { h, log } = grantTurn(t, async () => true);
  await h.send({ message: 'Append it.' });
  assert.equal(h.state.executed.length, 0);
  assert.deepEqual(log, ['check', 'redeem', 'revoke']);
});

// Re-review 689d17a P1-1, delayed redeem response through the real chat loop and the real registry client:
// the front consumes the ticket (redeemed:true) and then completes a front-only failed-move revoke
// while that answer is in flight. Additional local expiry also refuses an answer delivered after D.
// Revocation completion itself now depends on the authenticated epoch acknowledgement.
function fencedTurn(t, { lateBy }) {
  const { createApprovalRegistry, REGISTRY_PROTOCOL } = require('./rust-approval-registry.cjs');
  let clock = 5000;
  const calls = [];
  const h = { current: null };
  const approvals = (op, payload) => new Promise((resolve) => {
    if (op === 'granted') return resolve({ status: 200, body: { granted: true, ticket: 'synthetic-ticket' } });
    if (op === 'revoke') { calls.push({ op }); return resolve({ status: 200, body: { revoked: true } }); }
    calls.push({ op, payload, ok: (body) => resolve({ status: 200, body }) });
  });
  const gate = createApprovalRegistry({ approvals, log: () => {}, monotonic: () => clock });
  const grants = { check: gate.chatWideApproved, redeem: gate.redeemChatGrant, revoke: gate.revokeChatGrant };
  h.current = harness(t, { grants, onPending: () => assert.fail('a granted write shows no card') });
  store(h.current.a, 'chat-679', [{ role: 'user', content: 'Append it.' }]);
  h.current.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('Done.')]);
  async function run() {
    const sending = h.current.send({ message: 'Append it.' });
    let redeem;
    for (let i = 0; i < 400 && !(redeem = calls.find((c) => c.op === 'redeem')); i++) await new Promise((r) => setTimeout(r, 5));
    assert.ok(redeem, 'the write was redeemed');
    clock += lateBy; // extra local expiry, independent of the epoch acknowledgement
    redeem.ok({ redeemed: true, protocol: REGISTRY_PROTOCOL, window_ms: 2000 });
    const events = await sending;
    await new Promise((r) => setImmediate(r));
    return events;
  }
  return { h: h.current, calls, run };
}
test("S9: a redeemed response arriving after its local expiry is never dispatched", async (t) => {
  const { h, calls, run } = fencedTurn(t, { lateBy: 2000 });
  const events = await run();
  assert.equal(h.state.executed.length, 0, 'the write never ran');
  const result = events.find((e) => e.type === 'tool_result');
  assert.equal(result.notRun, true);
  assert.equal(result.declined, undefined, 'not a decline');
  assert.match(result.text, /permission for synthetic_append could not be checked, so it was not run/);
  assert.equal(calls.filter((c) => c.op === 'started').length, 0);
});
test('S9: redeemed:true in time is dispatched once, then its local fence closes', async (t) => {
  const { h, calls, run } = fencedTurn(t, { lateBy: 1999 });
  await run();
  assert.equal(h.state.executed.length, 1);
  assert.equal(calls.filter((c) => c.op === 'started').length, 0);
});

test('nothing is written when the reply finishes, when someone already saved past the turn, or for a deleted chat', async (t) => {
  const done = harness(t);
  store(done.a, 'chat-679', [USER]);
  done.state.turns.push([say('A whole poem.')]);
  const events = await done.send({ message: USER.content });
  assert.equal(events.at(-1).type, 'done');
  assert.deepEqual(readStored(done.a, 'chat-679'), [USER], 'a finished reply is saved by the client, not here');

  const stopped = harness(t);
  // The client pressed Stop and saved its own copy first (tab still open).
  const saved = [USER, { role: 'assistant', content: 'Steam', model: 'Stopped' }];
  store(stopped.a, 'chat-679', saved);
  stopped.state.turns.push([say('Steam'), DISCONNECT]);
  await stopped.send({ message: USER.content });
  assert.deepEqual(readStored(stopped.a, 'chat-679'), saved, 'not appended twice');

  const other = harness(t);
  store(other.a, 'chat-679', [{ role: 'user', content: 'a different message' }]);
  other.state.turns.push([say('Steam'), DISCONNECT]);
  await other.send({ message: USER.content });
  assert.equal(readStored(other.a, 'chat-679').length, 1, 'the user message never reached storage: nothing is guessed');

  const deleted = harness(t);
  store(deleted.a, 'chat-679', [USER]);
  require('./chat-lists.cjs').addTombstone(deleted.a.dir, 'chat-679');
  deleted.state.turns.push([say('Steam'), DISCONNECT]);
  await deleted.send({ message: USER.content });
  const after = readStored(deleted.a, 'chat-679') || [];
  assert.ok(!after.some((e) => e && e.role === 'assistant'), 'a deleted chat is not written back');
  // #1071 slice 6: the turn's end asks the store to sweep a deleted chat (tombstoned, in no list):
  // its leftover transcript goes too, under the store's lock; Node removes nothing itself.
  await tick();
  assert.equal(fs.existsSync(path.join(deleted.a.dir, 'history-chat-679.json')), false);
  // #4134 regression guard: a non-tombstoned chat must NOT be swept by deleteChat at turn end.
  const kept = harness(t);
  store(kept.a, 'chat-679', [USER]);
  kept.state.turns.push([say('Still here'), DISCONNECT]);
  await kept.send({ message: USER.content });
  assert.equal(kept.a.transcripts.calls.some((c) => c.url === '/v1/chat/delete'), false, 'non-tombstoned turn must not call deleteChat');
  const keptHistory = readStored(kept.a, 'chat-679');
  assert.equal(keptHistory.length, 2);
  assert.equal(keptHistory[1].content, 'Still here');
  assert.equal(keptHistory[1].interrupted, true);
});

test('the reply is kept in the requesting account\'s workspace only', async (t) => {
  const h = harness(t, { workspaces: (n, a, b) => (n === 0 ? a : b) });
  store(h.a, 'chat-679', [USER]);
  store(h.b, 'chat-679', [USER]);
  h.state.turns.push([say('Steam'), DISCONNECT]);
  await h.send({ message: USER.content });
  assert.equal(readStored(h.a, 'chat-679').length, 2, 'written to the account the request began as');
  assert.deepEqual(readStored(h.b, 'chat-679'), [USER], 'another account with the same chat id is untouched');
});

test('an error caused by the disconnect (an aborted round-2 compaction) does not drop the kept reply', async (t) => {
  const context = require('./chat-context.cjs');
  const realMeasure = context.measure;
  let rounds = 0, h = null;
  // Round 2 exceeds hardCeiling and needs overflow compaction (#3811); the client leaves during it and compaction fails as aborted.
  t.mock.method(context, 'measure', (...args) => { const m = realMeasure(...args); return ++rounds === 2 ? { ...m, used: m.limit + 1 } : m; });
  t.mock.method(context, 'compactOverflow', async () => { h.state.res.emit('close'); await tick(); throw new Error('This operation was aborted'); });
  h = harness(t);
  store(h.a, 'chat-679', [USER]);
  h.state.turns.push([say('I will read the notes first.'), toolCall('synthetic_read', { name: 'qa-679.md' }, 'call-r')], [say('never requested')]);
  await h.send({ message: USER.content });
  assert.equal(rounds, 2, 'the second round started');
  assert.equal(h.state.requests.length, 1, 'no second model request after the disconnect');
  const history = readStored(h.a, 'chat-679');
  assert.equal(history.length, 2, 'the reply is kept, not dropped as failed: ' + JSON.stringify(history));
  assert.equal(history[1].content, 'I will read the notes first.', 'the round-1 text is kept');
  assert.deepEqual(history[1].toolCalls.map((c) => [c.name, c.status, c.result]), [['synthetic_read', 'done', 'Zahl: 1']]);
  assert.equal(history[1].paused, undefined);
});

test('the record follows the stream the way the client does', async () => {
  const r = createTurnRecord();
  r.observe({ type: 'meta', route: 'smart', routingDecision: { role: 'smart' } });
  r.observe({ type: 'delta', text: 'I will check first.' });
  r.observe({ type: 'preamble', text: 'I will check first.' });
  r.observe({ type: 'tool', index: 0, name: 'synthetic_read', args: '{}' });
  r.observe({ type: 'tool_result', index: 0, name: 'synthetic_read', text: 'x'.repeat(5000) });
  r.observe({ type: 'tool_pending', index: 1, id: 'ap-1', name: 'synthetic_append', args: '{"a":1}', target: TARGET });
  const e = r.assistantEntry();
  assert.equal(e.content, 'I will check first.', 'cut off before an answer: the narration before the tools is kept as its text');
  assert.equal(e.model, 'Assistant · Auto (smart)');
  const bare = createTurnRecord();
  bare.observe({ type: 'tool_pending', index: 0, id: 'ap-2', name: 'synthetic_append', args: '{}' });
  assert.equal(bare.assistantEntry().model, 'Stopped', 'no text at all and nothing saved: the Stopped placeholder');
  assert.equal(e.toolCalls[0].result.length, 4000, 'results are clipped as the chip clips them');
  assert.deepEqual({ status: e.toolCalls[1].status, target: e.toolCalls[1].target, approvalId: e.toolCalls[1].approvalId }, { status: 'stopped', target: TARGET, approvalId: undefined });

  const failed = createTurnRecord();
  failed.observe({ type: 'tool', index: 0, name: 'w', args: '{}' });
  failed.observe({ type: 'tool_result', index: 0, name: 'w', text: 'ok', applied: true });
  failed.observe({ type: 'delta', text: 'partial' });
  failed.observe({ type: 'error', text: 'boom' });
  assert.deepEqual(failed.assistantEntry(), { role: 'assistant', content: '', toolCalls: [{ name: 'w', args: '{}', result: 'ok', status: 'done', applied: true }], paused: { reason: 'stopped', applied: 1 } },
    'a failed reply is kept only as the record of the change it saved');
  const failedNothing = createTurnRecord();
  failedNothing.observe({ type: 'error', text: 'boom' });
  assert.equal(failedNothing.assistantEntry(), null);

  const declined = createTurnRecord();
  declined.observe({ type: 'paused', reason: 'declined', applied: 0, declined: ['synthetic_append', 'bad name"'] });
  assert.deepEqual(declined.assistantEntry().paused, { reason: 'declined', applied: 0, declined: ['synthetic_append'] });
  assert.equal(await saveInterruptedTurn({ workspace: null, chatId: 'x', message: 'm', entry: {} }), 'no-chat');
});

test('#1438: a saved interrupted turn keeps the cause of a check that could not answer, and nothing else', () => {
  const kept = createTurnRecord();
  kept.observe({ type: 'meta', route: 'local', routing: { route: 'local', reason: 'check-unavailable', detail: 'deadline' } });
  kept.observe({ type: 'delta', text: 'Answer.' });
  assert.deepEqual(kept.assistantEntry().routeTarget, { route: 'local', reason: 'check-unavailable', detail: 'deadline' });

  // A cause only rides with check-unavailable, as the live reply's meta does.
  const otherReason = createTurnRecord();
  otherReason.observe({ type: 'meta', route: 'local', routing: { route: 'local', reason: 'mode', detail: 'deadline' } });
  otherReason.observe({ type: 'delta', text: 'Answer.' });
  assert.deepEqual(otherReason.assistantEntry().routeTarget, { route: 'local', reason: 'mode' });

  // Only the badge's code shape is kept; anything else is dropped rather than stored.
  const malformed = createTurnRecord();
  malformed.observe({ type: 'meta', route: 'local', routing: { route: 'local', reason: 'check-unavailable', detail: 'Bad Cause!' } });
  malformed.observe({ type: 'delta', text: 'Answer.' });
  assert.deepEqual(malformed.assistantEntry().routeTarget, { route: 'local', reason: 'check-unavailable' });
});

// sbstndalton/noevia#1071 slice 4: the store is the only writer of the transcript. Without it, or when it
// refuses, the interrupted reply is not kept and nothing writes the file itself.
test('the interrupted reply goes through the transcript store and fails closed without it', async (t) => {
  const unavailable = harness(t, { workspaces: (_n, a) => ({ ...a, transcripts: { appendIfLast: async () => { throw Object.assign(new Error('The project store is busy. Try again shortly.'), { status: 503 }); } } }) });
  store(unavailable.a, 'chat-679', [USER]);
  const before = fs.readFileSync(unavailable.a.historyPath('chat-679'), 'utf8');
  const warned = [];
  t.mock.method(console, 'warn', (...args) => { warned.push(args.join(' ')); });
  unavailable.state.turns.push([say('Steam'), DISCONNECT]);
  await unavailable.send({ message: USER.content });
  assert.equal(fs.readFileSync(unavailable.a.historyPath('chat-679'), 'utf8'), before, 'no local fallback write');
  assert.ok(warned.some((w) => /could not keep an interrupted reply/.test(w)), warned.join('\n'));
  assert.deepEqual(fs.readdirSync(unavailable.a.dir).filter((n) => n.endsWith('.tmp')), [], 'no temp file left');
  // S1: the transcript did not take the reply, so its partial is kept (unmarked) as the only copy.
  const { partialFor, readPartial } = require('./chat-partial.cjs');
  const kept = partialFor(unavailable.a.dir, 'chat-679');
  assert.equal(kept?.content, 'Steam', JSON.stringify(kept));
  assert.equal(kept.interrupted, true);
  assert.equal('running' in readPartial(unavailable.a.dir, 'chat-679'), false, 'no running marker after the turn ended');

  // S1: the store has no user message to append after ('no-user-message'): the partial is kept too.
  const missing = harness(t, { workspaces: (_n, a) => ({ ...a, transcripts: { appendIfLast: async () => 'no-user-message' } }) });
  t.mock.method(console, 'log', () => {});
  missing.state.turns.push([say('Steam rises'), DISCONNECT]);
  await missing.send({ message: USER.content });
  assert.equal(partialFor(missing.a.dir, 'chat-679')?.content, 'Steam rises');
  assert.equal('running' in readPartial(missing.a.dir, 'chat-679'), false);

  // The success path still clears it.
  const fine = harness(t);
  store(fine.a, 'chat-679', [USER]);
  fine.state.turns.push([say('Steam'), DISCONNECT]);
  await fine.send({ message: USER.content });
  assert.equal(partialFor(fine.a.dir, 'chat-679'), null, 'a kept reply clears its partial');

  const ws = workspaceAt(fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-679-store-')), 'synthetic-user-c');
  t.after(() => fs.rmSync(ws.dir, { recursive: true, force: true }));
  store(ws, 'c1', [USER]);
  await assert.rejects(saveInterruptedTurn({ workspace: { ...ws, transcripts: undefined }, chatId: 'c1', message: USER.content, entry: { role: 'assistant', content: 'x' } }), /transcript store is not available/);
  assert.deepEqual(readStored(ws, 'c1'), [USER]);
  const calls = [];
  const recorded = { ...ws, transcripts: require('../tests/server/project-store-server.cjs').localTranscripts(ws.dir, calls) };
  assert.equal(await saveInterruptedTurn({ workspace: recorded, chatId: 'c1!', message: USER.content, entry: { role: 'assistant', content: 'qa kept' } }), 'saved');
  assert.deepEqual(calls.map((c) => [c.url, c.body.chat]), [['/v1/history/append-if-last', 'c1']], 'the reduced id, one store op');
  assert.equal(await saveInterruptedTurn({ workspace: recorded, chatId: 'c1', message: USER.content, entry: { role: 'assistant', content: 'qa again' } }), 'not-last', 'a retry finds its reply already kept');
});

test('S9: a revoke during executor setup is stopped, never declined or audited as a completed write', async t => {
  const { createApprovalRegistry, REGISTRY_PROTOCOL } = require('./rust-approval-registry.cjs');
  let sends = 0;
  const gate = createApprovalRegistry({ approvals: async op => ({ status:200, body: op === 'granted'
    ? { granted:true, ticket:'synthetic-ticket' }
    : { redeemed:true, protocol:REGISTRY_PROTOCOL, window_ms:2000 } }) });
  const tools = require('./toolboxes.cjs').createToolboxes({ serverRemote: () => false,
    scope: new (require('node:async_hooks').AsyncLocalStorage)(),
    mcpTools: () => new Map([['synthetic_append', {}]]),
    executeMcp: async () => {
      await tick();
      gate.frontRevoked('synthetic-user-a', 'chat-679');
      return require('./tool-write-fence.cjs').send(() => { sends++; return 'written'; });
    },
  });
  const h = harness(t, { execute:tools.executeToolCall,
    grants:{ check:gate.chatWideApproved, redeem:gate.redeemChatGrant, revoke:gate.revokeChatGrant },
    onPending:() => assert.fail('grant already present') });
  store(h.a, 'chat-679', [{ role:'user', content:'Append it.' }]);
  h.state.turns.push([toolCall('synthetic_append', APPEND, 'call-1')], [say('Stopped.')]);
  const events = await h.send({ message:'Append it.' });
  assert.equal(sends, 0);
  const result = events.find(e => e.type === 'tool_result');
  assert.equal(result.notRun, true);
  assert.equal(result.declined, undefined);
  assert.match(result.text, /permission changed before the write was sent/);
});
