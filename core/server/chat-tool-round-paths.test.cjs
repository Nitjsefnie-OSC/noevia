'use strict';
// The chat loop's tool-round paths as production runs them (no durable-turn recorder; #846 removed
// that dormant seam). Every assertion here held before the removal, with the seam not wired, and
// still holds after it. Synthetic provider, tool and approval gate only.
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path'), os = require('node:os');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const { createStepSupervision } = require('./step-supervision.cjs');

const toolCallFrame = (name) => ({ choices: [{ delta: { content: 'Preamble', tool_calls: [{ index: 0, id: 'call-fixture', function: { name, arguments: '{}' } }] } }] });
const stream = (...frames) => ({ ok: true, body: (async function* () { for (const f of frames) yield Buffer.from('data: ' + JSON.stringify(f) + '\n\n'); })() });
// readOnly: the one tool is a read (#1456). toolResult/passThrough: the result the model is given is the
// tool's own text, not the 'reduced' stub (#1551). ctxSize: the loaded model's context allocation.
async function run(t, { second = 'text', toolThrows = false, stepSupervision = null, providerId = 'default', decision = 'approve_all',
  readOnly = false, toolResult = 'complete synthetic result', passThrough = false, ctxSize = 32768 } = {}) {
  const toolName = readOnly ? 'synthetic_read' : 'synthetic_write';
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-tool-round-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const events = [], res = new EventEmitter();
  res.writeHead = () => {}; res.write = (line) => events.push(JSON.parse(line.slice(6))); res.end = () => { res.writableEnded = true; res.emit('finish'); };
  const requests = [], decisions = [];
  let executions = 0;
  const baseUrl = `http://${providerId}.invalid`;
  const fetch = async (url, init) => {
    requests.push({ url: String(url), body: JSON.parse(init.body) });
    if (requests.length === 1) return stream(toolCallFrame(toolName));
    if (second === 'stream-error') return stream({ error: { message: 'synthetic provider overload' } });
    if (second === 'throw') throw Error('mock model died');
    if (second === 'ctx-overflow-once' && requests.length === 2) return new Response(JSON.stringify({ error: { message: 'request exceeds the available context size' } }), { status: 400, headers: { 'content-type': 'application/json' } });
    return stream({ choices: [{ delta: { content: 'synthetic final answer' } }] });
  };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: ctxSize } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {} }, crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [] }),
    skillsIndexFor: () => [], getProvider: () => ({ id: providerId, baseUrl }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(['gdrive']), connectedBoxes: () => [],
    toolPolicy: { mode: (_user, _name, write) => (write ? 'ask' : 'allow') }, requestScope: { getStore: () => ({ workspace: { userId: 'synthetic-user' } }) },
    resolveTools: () => ({ tools: [{ type: 'function', function: { name: toolName, parameters: { type: 'object' } } }], dropped: [] }), isWriteTool: (name) => name === 'synthetic_write',
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: (text) => ({ text: passThrough ? String(text) : 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [], grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, recordUsage() {}, recordToolUse() {},
    executeToolCall: async () => { executions++; if (toolThrows) throw Error('connection lost after write'); return toolResult; },
    awaitApproval: async (args) => { decisions.push(Object.keys(args).sort()); return decision === 'approve_all' ? 'approve' : decision; },
    stepSupervision,
  });
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'fixture-chat', message: 'synthetic write' });
  return { events, requests, decisions, executions };
}
const errors = (r) => r.events.filter((e) => e.type === 'error');
const supervisor = (action) => createStepSupervision({ enabled: () => true, provider: { decide: async () => ({ action }) } });

test('an approved write runs once, the next round carries its framed, reduced result, and the reply completes', async (t) => {
  const r = await run(t);
  assert.equal(r.executions, 1); assert.equal(r.requests.length, 2);
  assert.equal(r.decisions.length, 1, 'one approval card');
  for (const key of ['abortSignal', 'chatId', 'id', 'userId']) assert.ok(r.decisions[0].includes(key), key);
  assert.match(r.requests[1].body.messages.at(-1).content, /^<untrusted kind="tool result"[^\n]*\nreduced\n<\/untrusted>$/);
  assert.ok(r.events.some((e) => e.type === 'done')); assert.deepEqual(errors(r), []);
});

test('a provider stream error after a tool round ends the reply with that error and nothing else runs', async (t) => {
  const r = await run(t, { second: 'stream-error' });
  assert.equal(r.executions, 1); assert.equal(r.requests.length, 2);
  assert.equal(errors(r).length, 1); assert.match(errors(r)[0].text, /The model stream failed/);
});

test('a model request that throws after a tool round reports the error without re-running the write', async (t) => {
  const r = await run(t, { second: 'throw' });
  assert.equal(r.executions, 1); assert.equal(r.requests.length, 2);
  assert.ok(errors(r).length >= 1);
});

test('a write whose execution throws is not retried: its chip gets the error and the model gets one more round', async (t) => {
  const r = await run(t, { toolThrows: true });
  assert.equal(r.executions, 1); assert.equal(r.requests.length, 2);
  assert.match(r.events.find((e) => e.type === 'tool_result').text, /^ERROR calling synthetic_write: connection lost after write/);
  assert.equal(r.requests[1].body.messages.at(-1).role, 'tool');
  assert.ok(r.events.some((e) => e.type === 'done'));
});

test('a declined write is not executed', async (t) => {
  const r = await run(t, { decision: 'deny' });
  assert.equal(r.executions, 0);
});

test('step supervision: verify adds a round on the same provider; escalate pauses after one; neither repeats the write', async (t) => {
  for (const providerId of ['default', 'openrouter-fixture', 'openai-fixture']) {
    const v = await run(t, { stepSupervision: supervisor('verify'), providerId });
    assert.equal(v.executions, 1); assert.equal(v.requests.length, 2);
    for (const req of v.requests) assert.ok(req.url.startsWith(`http://${providerId}.invalid`), `${providerId}: ${req.url}`);
    assert.match(v.requests[1].body.messages.at(-1).content, /Check the preceding/);
  }
  const e = await run(t, { stepSupervision: supervisor('escalate') });
  assert.equal(e.executions, 1); assert.equal(e.requests.length, 1);
  assert.equal(e.events.find((x) => x.type === 'paused')?.reason, 'supervision');
});

test('a thrown write still reaches step supervision once, and escalation stops before another round', async (t) => {
  let calls = 0;
  const counting = createStepSupervision({ enabled: () => true, provider: { decide: async () => { calls++; return { action: 'escalate' }; } } });
  const r = await run(t, { toolThrows: true, stepSupervision: counting });
  assert.equal(r.executions, 1); assert.equal(r.requests.length, 1); assert.equal(calls, 1);
  assert.equal(r.events.find((x) => x.type === 'paused')?.reason, 'supervision');
});

// #1456: a read that changed nothing is stopped only by a confident verdict; a weak one lets the model answer.
const scoredStop = (scores) => createStepSupervision({ enabled: () => true, provider: { decide: async () => ({ action: 'escalate', scores }) } });
test('a read-only round pauses on a confident stop verdict and not on a weak one (#1456)', async (t) => {
  const quiet = await run(t, { readOnly: true, stepSupervision: scoredStop({ continue: 0.3, verify: 0.3, escalate: 0.4 }) });
  assert.equal(quiet.executions, 1); assert.equal(quiet.requests.length, 2, 'the model reads the result and answers');
  assert.equal(quiet.events.some((e) => e.type === 'paused'), false);
  assert.ok(quiet.events.some((e) => e.type === 'done')); assert.deepEqual(errors(quiet), []);
  const stopped = await run(t, { readOnly: true, stepSupervision: scoredStop({ continue: 0.1, verify: 0.1, escalate: 0.8 }) });
  assert.equal(stopped.executions, 1); assert.equal(stopped.requests.length, 1);
  assert.equal(stopped.events.find((x) => x.type === 'paused')?.reason, 'supervision');
});

// #1551: a tool result too big for the context is shrunk (head and tail kept, marked), not an error.
test('a tool result too big for a small context is shrunk and the reply goes on (#1551)', async (t) => {
  const r = await run(t, { readOnly: true, passThrough: true, ctxSize: 4096, toolResult: 'synthetic line of text. '.repeat(600) });
  assert.deepEqual(errors(r), [], JSON.stringify(errors(r)));
  assert.equal(r.requests.length, 2, 'the model gets its one more round with the shrunk result');
  const sent = r.requests[1].body.messages.at(-1);
  assert.equal(sent.role, 'tool');
  assert.match(sent.content, /^<untrusted kind="tool result"[^\n]*\n[\s\S]*\n\[truncated \d+ chars\]\n[\s\S]*\n<\/untrusted>$/);
  assert.ok(r.events.some((e) => e.type === 'done'));
  // #1587: the person is told the answer rests on a shortened result.
  assert.ok(r.events.some((e) => e.type === 'warning' && /A tool result was shortened to fit this model's context/.test(e.text)), JSON.stringify(r.events.filter((e) => e.type === 'warning')));
});

test('a tool result that fits gives no shortened-result warning (#1587)', async (t) => {
  const r = await run(t, { readOnly: true, passThrough: true });
  assert.ok(!r.events.some((e) => e.type === 'warning' && /shortened to fit/.test(e.text)));
});

// #1551: the meter is sent again after a tool round, so it counts that round's tool output.
test('the context meter is sent again after a tool round and counts its output (#1551)', async (t) => {
  const r = await run(t, { readOnly: true, passThrough: true, toolResult: 'synthetic line of text. '.repeat(200) });
  const meters = r.events.filter((e) => e.type === 'context');
  assert.equal(meters.length, 2, 'one when the request is prepared, one after the tool round');
  assert.ok(meters[1].used > meters[0].used + 1000, `${meters[0].used} -> ${meters[1].used}`);
});

test('a shortened tool result warns at most once per round when both reserve_exhausted and reserve_exhausted_upstream fire (#1587)', async (t) => {
  const r = await run(t, { readOnly: true, passThrough: true, ctxSize: 4096, second: 'ctx-overflow-once', toolResult: 'synthetic line of text. '.repeat(600) });
  assert.deepEqual(errors(r), [], JSON.stringify(errors(r)));
  const streamed = r.requests.filter((req) => req.body.stream === true);
  assert.equal(streamed.length, 3, 'initial tool call, reserve_exhausted continuation, then reserve_exhausted_upstream retry');
  const firstTool = streamed[1].body.messages.at(-1).content;
  const secondTool = streamed[2].body.messages.at(-1).content;
  assert.match(firstTool, /\[truncated \d+ chars\]/);
  assert.match(secondTool, /\[truncated \d+ chars\]/);
  assert.ok(secondTool.length < firstTool.length, `expected upstream recovery to shorten further (${secondTool.length} < ${firstTool.length})`);
  assert.ok(r.events.some((e) => e.type === 'done'));
  const warnings = r.events.filter((e) => e.type === 'warning' && /shortened to fit this model's context/.test(e.text));
  assert.equal(warnings.length, 1, JSON.stringify(warnings));
});
