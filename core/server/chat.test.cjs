'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path'), crypto = require('node:crypto');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolboxes } = require('./toolboxes.cjs');
const { createDriveTools } = require('./gdrive-tools.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createApprovals } = require('../tests/server/approvals-reference.cjs');

async function runDriveCall(t, { name, files = [], ragOverride = null, savedMode = null, connected = true, decision = 'approve', policyDuringApproval = null, autoDecision = null, history = [], sampling = undefined, autoSamplingEnabled = undefined, message = 'Synthetic Drive request', codeRoleConfigured = false, beforeChat = null, sourceWaitMs = undefined, projectId = undefined, realRag = false, stepSupervision = null }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-drive-chat-'));
  // L38 F8: personal boxes come from a project list, a turn pick or a saved opt-in, not from a connected Drive or the message's
  // wording. This test is about what happens once the box is on offer, so this person has opted in.
  fs.writeFileSync(path.join(dir, 'account-preferences.json'), JSON.stringify({ tools: { personal: ['gdrive', 'diary', 'storage-files', 'nextcloud-files', 'nextcloud-notes', 'nextcloud-calendar', 'nextcloud-mail'] } }));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const user = { id: 'synthetic-user' }, project = { id: projectId || 'synthetic-project', model: 'synthetic-model', routing: autoDecision ? 'auto' : 'manual', toolboxes: ['core'], files, ...(sampling !== undefined ? { sampling } : {}) };
  const workspace = { userId: user.id, dir };
  const store = { workspace: { userId: user.id }, authn: { user } };
  const requestScope = { getStore: () => store, run: (_scope, fn) => fn() };
  const accounts = { forUser: () => ({ drive: { state: () => ({ state: connected ? 'connected' : 'disconnected' }) } }) };
  const definitions = createDriveTools({ accounts });
  const executions = [], approvals = [], requests = [], events = [], audits = [];
  let currentMode = savedMode;
  const approvalGate = createApprovals();
  const driveTools = { ...definitions, execute: async (_user, tool) => { executions.push(tool); return 'synthetic Drive result'; } };
  const toolbox = createToolboxes({
    boxes: [driveTools.box], driveTools, offered: (id) => id !== 'gdrive',
    mcpBoxes: () => [], mcpTools: () => new Map(), prefill: { budgetFor: () => null, rateFor: () => 0 }, requestScope,
    scope: requestScope, documentSources: { notice: () => '' }, workspace: () => ({ dir }),
  });
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = (line) => events.push(JSON.parse(line.slice(6)));
  res.end = () => { res.writableEnded = true; res.emit('finish'); };
  let round = 0;
  const fetch = async (_url, options) => {
    requests.push(JSON.parse(options.body));
    const called = round++ === 0;
    const frame = called
      ? { choices: [{ delta: { tool_calls: [{ index: 0, id: 'synthetic-call', function: { name, arguments: '{}' } }] } }] }
      : { choices: [{ delta: { content: 'Done.' } }] };
    return { ok: true, body: (async function* () { yield Buffer.from(`data: ${JSON.stringify(frame)}\n\n`); })() };
  };
  const handler = createChatHandler({
    stepSupervision,
    fs, path, crypto, fetch, reasoningEffort: require('./reasoning-effort.cjs'), createToolExchange,
    rag: ragOverride || (realRag ? require('./rag.cjs') : { filesContext: async () => null }), prefill: { recordSample() {} }, reduceToolResult: require('./tool-result-reduce.cjs').reduceToolResult,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000,
    authService: { audit: (...args) => audits.push(args), db: autoSamplingEnabled === undefined ? undefined : { prepare: () => ({ get: () => ({ value: String(autoSamplingEnabled) }) }) } },
    toolPolicy: { mode: (_user, _tool, write) => currentMode === 'block' ? 'block' : write ? 'ask' : currentMode || 'allow' },
    modelManager: { enabled: true, load: async () => ({ ok: true }), health: async () => ({ ok: true, body: { all_models_loaded: ['synthetic-model', 'fast-model', 'smart-model', ...(codeRoleConfigured ? ['code-model'] : [])].map(model_name => ({ model_name, loaded: true, recipe_options: { ctx_size: 32768 } })) } }) },
    requestScope, currentWorkspace: () => workspace, json() {}, getProject: () => project,
    getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid', label: 'Mock' }), providerHeaders: () => ({}), saveChats() {}, endpointApproved: () => true,
    diaryHeaders: () => ({}), diaryExtras: require('./diary-extras.cjs'), autoRoles: () => autoDecision ? { fast: 'fast-model', smart: 'smart-model', ...(codeRoleConfigured ? { code: 'code-model' } : {}) } : null, lastLoadedModel: () => null,
    classifyFastOrSmart: async (message) => typeof autoDecision === 'function' ? autoDecision(message) : autoDecision || 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    visionProbe: async () => ({ supported: false, reason: 'none' }), visionDescriptions: new Map(), skillsIndexFor: () => [],
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    ...toolbox, oauthServerIds: () => new Set(), accountReady: () => true,
    grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: approvalGate.chatWideApproved, awaitApproval: async (request) => {
      approvals.push(request);
      if (!policyDuringApproval) return decision;
      const waiting = approvalGate.awaitApproval(request);
      await policyDuringApproval({ setMode: (mode) => { currentMode = mode; }, decide: async (action) => {
        const pending = approvalGate.pendingApprovals.get(request.id);
        assert.equal(pending.userId, user.id);
        assert.equal(pending.decide(action), true);
      } });
      return waiting;
    },
    recordUsage() {}, recordToolUse() {}, ...(sourceWaitMs === undefined ? {} : { sourceWaitMs }),
  });
  if (beforeChat) await beforeChat({ project, workspace });
  await handler.handleChat({}, res, { message, projectId: project.id, chatId: 'synthetic-chat', history });
  assert.equal(events.some((event) => event.type === 'error'), false, JSON.stringify(events.filter((event) => event.type === 'error')));
  return { executions, approvals, requests, events, audits, project };
}

test('connected Drive read runs in chat without approval when omitted from ENABLED_TOOLBOXES', async (t) => {
  const r = await runDriveCall(t, { name: 'drive_read_file' });
  assert.ok(r.requests[0].tools.some((tool) => tool.function.name === 'drive_read_file'));
  assert.deepEqual(r.executions, ['drive_read_file']);
  assert.equal(r.approvals.length, 0);
  assert.equal(r.events.some((event) => event.type === 'tool_pending'), false);
});

test('saved ask still prompts for a Drive read and saved block withholds it', async (t) => {
  const ask = await runDriveCall(t, { name: 'drive_read_file', savedMode: 'ask' });
  assert.equal(ask.approvals.length, 1);
  assert.deepEqual(ask.executions, ['drive_read_file']);
  const blocked = await runDriveCall(t, { name: 'drive_read_file', savedMode: 'block' });
  assert.equal(blocked.requests.some((request) => request.tools?.some((tool) => tool.function.name === 'drive_read_file')), false);
  assert.deepEqual(blocked.executions, []);
});

test('Drive writes still require approval and disconnected accounts receive no Drive tools', async (t) => {
  const write = await runDriveCall(t, { name: 'drive_trash_file', decision: 'deny' });
  assert.equal(write.approvals.length, 1);
  assert.deepEqual(write.events.filter((event) => event.type === 'tool_pending').map((event) => [event.name, event.args]),
    [['drive_trash_file', '{}']]);
  assert.deepEqual(write.executions, []);
  const disconnected = await runDriveCall(t, { name: 'drive_read_file', connected: false });
  assert.equal(disconnected.requests[0].tools.some((tool) => tool.function.name === 'drive_read_file'), false);
  assert.deepEqual(disconnected.executions, []);
});

test('a pending Drive write is blocked when its policy changes before owner approval', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_trash_file', policyDuringApproval: async ({ setMode, decide }) => {
    setMode('block');
    await decide('approve');
  } });
  assert.equal(result.approvals.length, 1);
  assert.deepEqual(result.executions, []);
  assert.match(result.events.find((event) => event.type === 'tool_result')?.text || '', /blocked/i);
  assert.ok(result.audits.some(([event, , , details]) => event === 'tool.denied' && details.reason === 'blocked'));
});

test('a pending Drive read is blocked when its policy changes before approval', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_read_file', savedMode: 'ask', policyDuringApproval: async ({ setMode, decide }) => {
    setMode('block');
    await decide('approve');
  } });
  assert.equal(result.approvals.length, 1);
  assert.deepEqual(result.executions, []);
  assert.match(result.events.find((event) => event.type === 'tool_result')?.text || '', /blocked/i);
});

test('a pending Drive write still runs after approval when policy stays ask', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_trash_file', policyDuringApproval: async ({ decide }) => decide('approve') });
  assert.equal(result.approvals.length, 1);
  assert.deepEqual(result.executions, ['drive_trash_file']);
});

test('a project reply announces the sources placed in its prompt, bounded and limited to the project files (#552)', async (t) => {
  const files = [{ name: 'note-a.md', content: 'A' }, { name: 'docs/big.txt', content: 'B', attachment: { id: 'att-1' } }];
  const seen = [];
  const ragOverride = { filesContext: async (_project, readable, _query, userId, onSources) => {
    seen.push({ names: readable.map((f) => f.name), userId });
    onSources([
      { file: 'docs/big.txt', body: 'x'.repeat(5000), score: 0.83149, kind: 'excerpt' },
      { file: 'other-tenant-secret.md', body: 'must not leak', score: 0.99, kind: 'excerpt' },
      { file: 'note-a.md', body: '  short   note\n body ', kind: 'file' },
    ]);
    return 'Sources attached to this project';
  } };
  const r = await runDriveCall(t, { name: 'drive_read_file', files, ragOverride });
  const ev = r.events.filter((e) => e.type === 'sources');
  assert.equal(ev.length, 1);
  assert.deepEqual(seen, [{ names: ['note-a.md', 'docs/big.txt'], userId: 'synthetic-user' }]);
  assert.deepEqual(ev[0].sources.map((s) => [s.id, s.file, s.kind, s.score]), [['att-1', 'docs/big.txt', 'excerpt', 0.831], ['note-a.md', 'note-a.md', 'file', undefined]]);
  assert.ok(ev[0].sources[0].snippet.length <= 200);
  assert.equal(ev[0].sources[1].snippet, 'short note body');
  assert.equal(JSON.stringify(ev).includes('must not leak'), false);
  assert.ok(r.events.findIndex((e) => e.type === 'sources') < r.events.findIndex((e) => e.type === 'delta'), 'announced before the reply text');
});

test('in-progress status events carry a stable id next to their English text (#624)', async (t) => {
  const r = await runDriveCall(t, { name: 'drive_read_file' });
  const statuses = r.events.filter((e) => e.type === 'status');
  assert.ok(statuses.length >= 2, 'a preparing and a generating status');
  assert.deepEqual(statuses.map((e) => [e.id, e.text]).filter(([id]) => id === 'preparing' || id === 'generating'),
    [['preparing', 'Preparing response…'], ['generating', 'Generating response…']]);
  assert.ok(statuses.every((e) => typeof e.text === 'string' && e.text), 'the English text stays for older clients');
});

test('no sources event when nothing was retrieved', async (t) => {
  const r = await runDriveCall(t, { name: 'drive_read_file', files: [{ name: 'a.md', content: 'A' }], ragOverride: { filesContext: async (_p, _f, _q, _u, onSources) => { onSources([]); return null; } } });
  assert.equal(r.events.some((e) => e.type === 'sources'), false);
});

test('Auto route detail reaches only its reply metadata and model replay stays role/content only', async (t) => {
  const decision = { offered: [{ id: 'fast', label: 'Short answer' }, { id: 'smart', label: 'Reasoning' }],
    scores: { fast: 0.19, smart: 0.81 }, selectedRole: 'smart', effectiveRole: 'smart',
    backend: 'decision-service', model: 'convaiinnovations/laya', calibrated: false,
    latencyMs: 42, status: 'accepted', fallbackReason: null };
  // A leading assistant turn (nothing preceded it) is dropped by server-side
  // history normalization to keep strict chat templates happy, so this fixture
  // leads with the user turn it answers.
  const history = [{ role: 'user', content: 'Earlier question' }, { role: 'assistant', content: 'Earlier answer', routingDecision: decision }];
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'smart', routingDecision: decision }, history });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.model, 'smart-model'); assert.equal(meta.route, 'smart');
  assert.deepEqual(meta.routingDecision, decision);
  assert.deepEqual(result.requests[0].messages.find(message => message.content === 'Earlier answer'),
    { role: 'assistant', content: 'Earlier answer' });
  const guarded = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'code', routingDecision: { ...decision, selectedRole: 'code' } } });
  const guardedMeta = guarded.events.find(event => event.type === 'meta');
  assert.equal(guardedMeta.route, 'smart'); assert.equal(guardedMeta.routingDecision.selectedRole, 'code');
  assert.equal(guardedMeta.routingDecision.effectiveRole, 'smart');
  const manual = await runDriveCall(t, { name: 'drive_read_file' });
  assert.equal(manual.events.find(event => event.type === 'meta').routingDecision, undefined);
});

test('actual router decision flows through chat SSE with its scores and identity', async (t) => {
  const { createSystemOneRouter } = require('./system-one-router.cjs');
  const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'fast-model', smart: 'smart-model' }),
    fallback: async () => 'fast', log: () => {}, backend: { supports: () => true, locality: 'local',
      decide: async () => ({ selected: 'smart', scores: { fast: 0.125, smart: 0.875 }, metadata: { model: 'convaiinnovations/laya' } }) } });
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: message => router.classifyWithDetails(message) });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.route, 'smart'); assert.equal(meta.routingDecision.model, 'convaiinnovations/laya');
  assert.deepEqual(meta.routingDecision.scores, { fast: 0.125, smart: 0.875 });
  assert.equal(meta.routingDecision.status, 'accepted');
});

test('the code-routed request applies the coding sampling preset (issue #194)', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'code' }, codeRoleConfigured: true });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.sampling.preset, 'coding'); assert.equal(meta.sampling.source, 'auto');
  assert.deepEqual(meta.sampling.values, { temperature: 0.2, top_p: 0.9, repeat_penalty: 1.05 });
  assert.equal(result.requests[0].temperature, 0.2);
  assert.equal(result.requests[0].top_p, 0.9);
  assert.equal(result.requests[0].repeat_penalty, 1.05);
});

test('a fast-routed request with no creative wording sends no sampling override (general preset)', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'fast' } });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.sampling, undefined);
  assert.equal(result.requests[0].temperature, undefined);
});

test('an explicit project sampling override wins over the auto preset, key by key', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'code' }, sampling: { temperature: 0.6 }, codeRoleConfigured: true });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.sampling.source, 'auto'); // top_p/repeat_penalty still came from the preset
  assert.deepEqual(meta.sampling.values, { temperature: 0.6, top_p: 0.9, repeat_penalty: 1.05 });
  assert.equal(result.requests[0].temperature, 0.6);
});

test('automatic sampling presets off applies only the explicit override, never a preset', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'code' }, sampling: { temperature: 0.6 }, autoSamplingEnabled: false, codeRoleConfigured: true });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.sampling.preset, undefined); assert.equal(meta.sampling.source, 'explicit');
  assert.deepEqual(meta.sampling.values, { temperature: 0.6 });
  assert.equal(result.requests[0].temperature, 0.6);
  assert.equal(result.requests[0].top_p, undefined);
});

test('automatic sampling presets off with no explicit override sends nothing at all', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'code' }, autoSamplingEnabled: false, codeRoleConfigured: true });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.sampling, undefined);
  assert.equal(result.requests[0].temperature, undefined);
});

test('the creative heuristic promotes an otherwise fast-routed writing prompt', async (t) => {
  const result = await runDriveCall(t, { name: 'drive_read_file', autoDecision: { role: 'fast' }, message: 'Write a short story about a lighthouse keeper.' });
  const meta = result.events.find(event => event.type === 'meta');
  assert.equal(meta.sampling.preset, 'creative');
  assert.deepEqual(meta.sampling.values, { temperature: 0.9, top_p: 0.95 });
});

// #305 (model review): a free chat (no project at all — nobody has opened its per-chat model
// popup yet, so there is no explicit choice) routes through Auto when Fast/Smart roles are
// configured, matching the composer label; it falls back to the loaded model exactly as before
// when roles are not configured, so a server with no roles behaves exactly as today.
async function runFreeChat(t, { project = null, requestedProjectId = null, spaceId = null, rolesConfigured = true, loaded = 'loaded-model', message = 'Hello' } = {}) {
  const os = require('node:os'), path = require('node:path'), fs = require('node:fs'), crypto = require('node:crypto');
  const { EventEmitter } = require('node:events');
  const { createToolboxes } = require('./toolboxes.cjs');
  const { createToolExchange } = require('./tool-exchange.cjs');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-free-chat-'));
  // L38 F8: personal boxes come from a project list, a turn pick or a saved opt-in, not from a connected Drive or the message's
  // wording. This test is about what happens once the box is on offer, so this person has opted in.
  fs.writeFileSync(path.join(dir, 'account-preferences.json'), JSON.stringify({ tools: { personal: ['gdrive', 'diary', 'storage-files', 'nextcloud-files', 'nextcloud-notes', 'nextcloud-calendar', 'nextcloud-mail'] } }));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const user = { id: 'synthetic-user' };
  const store = { workspace: { userId: user.id }, authn: { user } };
  const requestScope = { getStore: () => store, run: (_scope, fn) => fn() };
  const driveTools = { box: { id: 'gdrive', tools: [] }, connected: () => false, execute: async () => 'unused' };
  const toolbox = createToolboxes({
    boxes: [], driveTools, offered: () => false, mcpBoxes: () => [], mcpTools: () => new Map(),
    prefill: { budgetFor: () => null, rateFor: () => 0 }, requestScope, scope: requestScope,
    documentSources: { notice: () => '' }, workspace: () => ({ dir }),
  });
  const events = [], requests = [], jsonReplies = [];
  const res = new EventEmitter();
  res.writeHead = () => {}; res.write = (line) => events.push(JSON.parse(line.slice(6)));
  res.end = () => { res.writableEnded = true; res.emit('finish'); };
  const fetch = async (_url, options) => {
    requests.push(JSON.parse(options.body));
    return { ok: true, body: (async function* () { yield Buffer.from(`data: ${JSON.stringify({ choices: [{ delta: { content: 'Synthetic reply.' } }] })}\n\n`); })() };
  };
  const handler = createChatHandler({
    fs, path, crypto, fetch, reasoningEffort: require('./reasoning-effort.cjs'), createToolExchange,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: require('./tool-result-reduce.cjs').reduceToolResult,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000,
    authService: { audit() {} }, toolPolicy: { mode: () => 'allow' },
    modelManager: { enabled: true, load: async () => ({ ok: true }), health: async () => ({ ok: true, body: { all_models_loaded: ['fast-model', 'smart-model', 'the-loaded-model', 'explicitly-chosen-model', 'project-model'].map((model_name) => ({ model_name, loaded: true, recipe_options: { ctx_size: 32768 } })) } }) },
    requestScope, currentWorkspace: () => ({ userId: user.id, dir }), json: (_res, status, body) => jsonReplies.push({ status, body }), getProject: () => project,
    getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid', label: 'Mock' }), providerHeaders: () => ({}), saveChats() {}, endpointApproved: () => true,
    diaryHeaders: () => ({}), diaryExtras: require('./diary-extras.cjs'),
    autoRoles: () => rolesConfigured ? { fast: 'fast-model', smart: 'smart-model' } : null,
    lastLoadedModel: () => loaded,
    classifyFastOrSmart: async () => 'fast',
    servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    visionProbe: async () => ({ supported: false, reason: 'none' }), visionDescriptions: new Map(), skillsIndexFor: () => [],
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    ...toolbox, oauthServerIds: () => new Set(), accountReady: () => true,
    grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, awaitApproval: async () => 'approve',
    recordUsage() {}, recordToolUse() {},
  });
  await handler.handleChat({}, res, { message, projectId: requestedProjectId || (project ? project.id : null),
    ...((spaceId || requestedProjectId) ? { spaceId: spaceId || requestedProjectId } : {}), chatId: 'synthetic-free-chat', history: [] });
  return { events, requests, jsonReplies };
}

test('an explicit missing project is refused before a model request', async (t) => {
  const { events, requests, jsonReplies } = await runFreeChat(t, { requestedProjectId: 'deleted-project' });
  assert.deepEqual(jsonReplies, [{ status: 404, body: { error: 'no such project' } }]);
  assert.equal(requests.length, 0);
  assert.equal(events.length, 0);
});

test('a free chat with a missing optional shadow context still reaches the model', async (t) => {
  const { requests, jsonReplies } = await runFreeChat(t, { spaceId: 'free' });
  assert.equal(jsonReplies.length, 0);
  assert.equal(requests.length, 1);
});

test('a free chat with Fast/Smart roles configured routes via classifyFastOrSmart, not the loaded model', async (t) => {
  const { events, requests } = await runFreeChat(t, { rolesConfigured: true });
  assert.equal(events.some((e) => e.type === 'error'), false, JSON.stringify(events.filter((e) => e.type === 'error')));
  assert.equal(requests[0].model, 'fast-model');
  const meta = events.find((e) => e.type === 'meta');
  assert.equal(meta.route, 'fast');
});

test('a free chat with no Fast/Smart roles configured falls back to the loaded model, exactly as before', async (t) => {
  const { events, requests } = await runFreeChat(t, { rolesConfigured: false, loaded: 'the-loaded-model' });
  assert.equal(events.some((e) => e.type === 'error'), false, JSON.stringify(events.filter((e) => e.type === 'error')));
  assert.equal(requests[0].model, 'the-loaded-model');
  const meta = events.find((e) => e.type === 'meta');
  assert.equal(meta.route, undefined, 'no routing decision when Auto never engaged');
});

test('a free chat with neither roles configured nor a model loaded is refused, exactly as before', async (t) => {
  const { requests, jsonReplies } = await runFreeChat(t, { rolesConfigured: false, loaded: null });
  assert.equal(requests.length, 0);
  assert.equal(jsonReplies.length, 1);
  assert.equal(jsonReplies[0].status, 400);
  assert.match(jsonReplies[0].body.error, /no model selected/);
});

test('an explicit per-chat choice (the free chat\'s own synthetic context project) always wins over Auto', async (t) => {
  // routing: 'manual' + an explicit model is exactly what the composer\'s ModelPopup writes to
  // the chat\'s own context project (diaryExtras.chatProjectId) once the person picks one.
  const explicit = { id: 'cowork-chat-context-c1', model: 'explicitly-chosen-model', routing: 'manual', toolboxes: [], files: [] };
  const { events, requests } = await runFreeChat(t, { project: explicit, rolesConfigured: true });
  assert.equal(events.some((e) => e.type === 'error'), false, JSON.stringify(events.filter((e) => e.type === 'error')));
  assert.equal(requests[0].model, 'explicitly-chosen-model');
  const meta = events.find((e) => e.type === 'meta');
  assert.equal(meta.route, undefined, 'an explicit model choice never goes through Auto routing');
});

test('a project explicitly set to manual routing is unaffected by the free-chat Auto default', async (t) => {
  const project = { id: 'p1', model: 'project-model', routing: 'manual', toolboxes: [], files: [] };
  const { events, requests } = await runFreeChat(t, { project, rolesConfigured: true });
  assert.equal(events.some((e) => e.type === 'error'), false, JSON.stringify(events.filter((e) => e.type === 'error')));
  assert.equal(requests[0].model, 'project-model');
  const meta = events.find((e) => e.type === 'meta');
  assert.equal(meta.route, undefined);
});

test('a project explicitly set to auto routing is unaffected (unchanged pre-existing behaviour)', async (t) => {
  const project = { id: 'p1', model: 'unused', routing: 'auto', toolboxes: [], files: [] };
  const { events, requests } = await runFreeChat(t, { project, rolesConfigured: true });
  assert.equal(events.some((e) => e.type === 'error'), false, JSON.stringify(events.filter((e) => e.type === 'error')));
  assert.equal(requests[0].model, 'fast-model');
  const meta = events.find((e) => e.type === 'meta');
  assert.equal(meta.route, 'fast');
});

// #409: the composer's Manual model pick had no server-side guard when it was saved
// (routes/projects.cjs now refuses it), but a project saved before that guard existed — or
// patched directly through the API — can still store Laya (the internal routing model) or an
// embedding/reranking model as its manual `model`. The chat path must not silently send a
// completions request to it; it refuses with a clear 409 instead of a garbled/system reply.
test('a stored manual project model that is Laya (stale data) is refused with a 409, never sent upstream', async (t) => {
  const project = { id: 'p1', model: 'laya_multilingual_f16', routing: 'manual', toolboxes: [], files: [] };
  // The system model is the section whose role says so (owner order 2026-12-01), whatever its name.
  const modelSystem = require('./model-system.cjs');
  modelSystem.rememberSectionRoles(JSON.stringify({ laya_multilingual_f16: 'system-routing' }));
  t.after(() => modelSystem.rememberSectionRoles(''));
  const { events, requests, jsonReplies } = await runFreeChat(t, { project, rolesConfigured: true });
  assert.equal(requests.length, 0, 'the non-chat model must never reach the provider');
  assert.equal(events.length, 0);
  assert.deepEqual(jsonReplies, [{ status: 409, body: { error: 'laya_multilingual_f16 is an embedding, reranking or routing model and cannot answer chat messages — pick a chat model in the model popup.' } }]);
});

test('a stored manual project model that is an embedding model (stale data) is refused with a 409', async (t) => {
  const project = { id: 'p1', model: 'nomic-embed-text-v1', routing: 'manual', toolboxes: [], files: [] };
  const { requests, jsonReplies } = await runFreeChat(t, { project, rolesConfigured: true });
  assert.equal(requests.length, 0);
  assert.equal(jsonReplies[0].status, 409);
  assert.match(jsonReplies[0].body.error, /nomic-embed-text-v1 is an embedding, reranking or routing model/);
});

test('an ordinary manual project model is unaffected by the #409 guard', async (t) => {
  const project = { id: 'p1', model: 'project-model', routing: 'manual', toolboxes: [], files: [] };
  const { requests, jsonReplies } = await runFreeChat(t, { project, rolesConfigured: true });
  assert.equal(jsonReplies.length, 0);
  assert.equal(requests[0].model, 'project-model');
});

// #1441: a file attached to a new chat whose upload was accepted (202) but not yet ingested.
// #2191 round 8: the front runs the operation and lists it in users/<id>/source-file-ops.json, which the
// chat re-reads (rust-source-ops.cjs); this stands in for the front's writes.
const attachDuringTurn = ({ name, after = 40, fail = false, never = false }) => async ({ project, workspace }) => {
  const file = require('node:path').join(workspace.dir, 'source-file-ops.json');
  const entry = { id: `op-${name}`, project: project.id, kind: 'upload', name, at: Date.now() };
  const save = (state) => { require('node:fs').writeFileSync(`${file}.tmp`, JSON.stringify({ version: 1, ops: [{ ...entry, state }] })); require('node:fs').renameSync(`${file}.tmp`, file); };
  save('running');
  if (never) return;
  setTimeout(() => {
    if (!fail) project.files = [...project.files, { name, content: 'Synthetic attached body.' }];
    save(fail ? 'failed' : 'ready');
  }, after);
};
const seeFiles = () => { const seen = []; return { seen, ragOverride: { filesContext: async (_p, readable) => { seen.push(readable.map((f) => f.name)); return null; } } }; };

test('a message sent right after an accepted background upload waits for it and includes the file (#1441)', async (t) => {
  const { seen, ragOverride } = seeFiles();
  const r = await runDriveCall(t, { name: 'drive_read_file', files: [{ name: 'old.md', content: 'Old' }], ragOverride, beforeChat: attachDuringTurn({ name: 'attached.md' }) });
  assert.deepEqual(seen, [['old.md', 'attached.md']]);
  assert.equal(r.events.find((e) => e.type === 'meta').sourcesNotReady, undefined);
  assert.equal(JSON.stringify(r.requests[0]).includes('not available to you'), false);
});

test('a file whose job failed does not hold the turn back and the reply meta names it, without contents (#1441)', async (t) => {
  const { seen, ragOverride } = seeFiles();
  const logs = []; const log = console.log; console.log = (...a) => { logs.push(a.join(' ')); };
  let r;
  try { r = await runDriveCall(t, { name: 'drive_read_file', ragOverride, beforeChat: attachDuringTurn({ name: 'broken.md', fail: true }) }); }
  finally { console.log = log; }
  assert.deepEqual(seen, []);
  assert.deepEqual(r.events.find((e) => e.type === 'meta').sourcesNotReady, [{ name: 'broken.md', reason: 'failed' }]);
  const system = r.requests[0].messages.filter((m) => m.role === 'system').map((m) => m.content).join('\n');
  assert.match(system, /"broken\.md".*not processed/);
  assert.equal(JSON.stringify(logs).includes('secret'), false);
  assert.equal(JSON.stringify(logs).includes('broken.md'), false);
});

test('a file still processing after the bounded wait is reported as not ready and the turn goes on (#1441)', async (t) => {
  const r = await runDriveCall(t, { name: 'drive_read_file', sourceWaitMs: 30, beforeChat: attachDuringTurn({ name: 'slow.md', never: true }) });
  assert.deepEqual(r.events.find((e) => e.type === 'meta').sourcesNotReady, [{ name: 'slow.md', reason: 'timeout' }]);
  assert.ok(r.events.some((e) => e.type === 'delta'), 'the turn still replied');
});

test('a free chat\'s attachment is shown with the user\'s turn as attached to the chat, not as project knowledge (#1441)', async (t) => {
  const files = [{ name: 'note.md', content: 'Synthetic codeword: PINEAPPLE-7.', attachment: { id: 'att-1', state: 'ready' } }];
  // The question names the file: a whole file is reported as a source only when named (#1457).
  const r = await runDriveCall(t, { name: 'drive_read_file', projectId: 'cowork-chat-context-c-synthetic1', files, realRag: true, message: 'Summarize note.md in one sentence.' });
  const messages = r.requests[0].messages;
  const system = messages.filter((m) => m.role === 'system').map((m) => m.content).join('\n');
  assert.doesNotMatch(system, /Chat attachments|knowledge-file|user's project|PINEAPPLE/);
  const user = messages.filter((m) => m.role === 'user').at(-1).content;
  assert.match(user, /^The user attached these files to this chat \(1\): "note\.md"/);
  assert.match(user, /<untrusted[^>]*kind="file"[\s\S]*PINEAPPLE-7/);
  assert.ok(user.endsWith('Summarize note.md in one sentence.'), 'the file comes before the question');
  assert.deepEqual(r.events.find((e) => e.type === 'sources').sources.map((s) => s.file), ['note.md']);
});

test('a real project keeps its project and knowledge-file framing in the system message (#1441)', async (t) => {
  const files = [{ name: 'note.md', content: 'Synthetic codeword: PINEAPPLE-7.' }];
  const r = await runDriveCall(t, { name: 'drive_read_file', files, realRag: true, message: 'Summarize this file in one sentence.' });
  const system = r.requests[0].messages.filter((m) => m.role === 'system').map((m) => m.content).join('\n');
  assert.match(system, /Relevant knowledge-file excerpts for this message:\nSources attached to this project \(1\)/);
  assert.equal(r.requests[0].messages.filter((m) => m.role === 'user').at(-1).content, 'Summarize this file in one sentence.');
});

test('step supervision is given the user\'s own message as the goal, not the attached file text (#1441)', async (t) => {
  const files = [{ name: 'note.md', content: 'Synthetic codeword: PINEAPPLE-7.', attachment: { id: 'att-1', state: 'ready' } }];
  const goals = [];
  const stepSupervision = require('./step-supervision.cjs').createStepSupervision({ enabled: () => true, deadlineMs: 500, log() {},
    provider: { decide: async (state) => { goals.push(state.goal); return { action: 'continue' }; } } });
  await runDriveCall(t, { name: 'drive_read_file', projectId: 'cowork-chat-context-c-synthetic2', files, realRag: true, stepSupervision, message: 'Summarize this file in one sentence.' });
  assert.deepEqual(goals, ['Summarize this file in one sentence.']);
});
