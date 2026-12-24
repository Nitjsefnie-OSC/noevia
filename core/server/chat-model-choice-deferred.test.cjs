'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// Per-chat model choice on a turn Node runs (noevia-rs chat_model.rs; the front's native prepare defers brain-context,
// skills-ledger, routing-modes and provider turns here). The front relays the body unchanged and, with its switch on,
// sets rust-chat-turn.cjs CHOICE_HEADER; Node then honours `routing` / `model`. Without the header the fields are
// ignored, exactly as before. The turn runs through the real bridge (createTurnBridge) and the real chat handler with
// a synthetic engine; the model it answers with is read from the stream's meta event. Synthetic fixtures; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const turn = require('./rust-chat-turn.cjs');

const SECRET = 'synthetic-front-secret-0123456789abcdef';
const CATALOGUE = [
  { name: 'synthetic-project-model' }, { name: 'synthetic-chat-model' }, { name: 'synthetic-fast' }, { name: 'synthetic-smart' },
  { name: 'synthetic-vectors', labels: ['embedding'] },
];

function relayed({ choiceHeader = true, clientHeader = false } = {}) {
  const headers = { 'x-noevia-store-token': SECRET, [turn.USER_HEADER]: 'synthetic-user' };
  if (choiceHeader || clientHeader) headers['x-noevia-chat-choice'] = choiceHeader ? '1' : 'yes';
  const req = { method: 'POST', url: turn.TURN_PATH, socket: { remoteAddress: '127.0.0.1' }, headers };
  assert.equal(turn.createTurnBridge({ secret: SECRET, json: () => {} }).accept(req, {}), 'turn');
  return req;
}

test('the front\'s choice header is read with the relay and removed before anything else reads the request', () => {
  const on = relayed();
  assert.equal(on.headers['x-noevia-chat-choice'], undefined);
  assert.equal(turn.relayedChoice(on), true);
  assert.equal(turn.relayedChoice(relayed({ choiceHeader: false })), false);
  assert.equal(turn.relayedChoice(relayed({ choiceHeader: false, clientHeader: true })), false, 'only the value the front sets counts');
  assert.equal(turn.relayedChoice({ headers: { 'x-noevia-chat-choice': '1' } }), false, 'never on a request that is not a relayed turn');
});

test('a relayed Cowork start with the header never takes the choice path, and the header is still removed', () => {
  const cowork = { method: 'POST', url: require('./rust-chat-edge.cjs').COWORK_PATH, socket: { remoteAddress: '127.0.0.1' },
    headers: { 'x-noevia-store-token': SECRET, [turn.USER_HEADER]: 'synthetic-user', 'x-noevia-chat-choice': '1' } };
  assert.equal(turn.createTurnBridge({ secret: SECRET, json: () => {} }).accept(cowork, {}), 'turn');
  assert.equal(cowork.headers['x-noevia-chat-choice'], undefined);
  assert.equal(turn.relayedChoice(cowork), false);
  const choice = require('./chat-model-choice.cjs');
  assert.deepEqual(choice.fromTurn({ routing: 'manual', model: 'synthetic-chat-model' }, turn.relayedChoice(cowork)), choice.INHERIT);
});

async function send(t, { project, body, req = relayed(), roles = null, ledger = false, catalogue = CATALOGUE, classify = async () => 'fast', routingModes = null }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-chat-choice-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  if (ledger) {
    // A skills ledger on file: the turn the front's native prepare defers as `skills-ledger`.
    fs.writeFileSync(path.join(dir, 'skill-history.json'), JSON.stringify({ v: 1, projects: { [project.id]: [
      { file: 'synthetic-skill.md', hash: 'a'.repeat(64), name: 'Synthetic skill', lines: ['0123456789abcdef'], chats: ['fixture-chat'], at: 1 }] } }));
  }
  const replies = [], upstream = [];
  const fetch = async (url, init) => { upstream.push({ url: String(url), body: init?.body }); const resObj = { ok: false, status: 500, json: async () => ({}), text: async () => '', body: null }; resObj.clone = () => resObj; return resObj; };
  const res = new EventEmitter(); res.writeHead = () => {}; res.write = (c) => { replies.push({ sse: String(c) }); }; res.end = () => { res.emit('finish'); };
  const rows = { default: { id: 'default', label: 'Local', baseUrl: 'http://fixture.invalid' }, 'cloud-a': { id: 'cloud-a', label: 'Synthetic Cloud', baseUrl: 'https://cloud.invalid', external: true } };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [] } }) }, routingModes,
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {}, diaryEnabled: () => false },
    crypto: require('node:crypto'), path, fs, fetch, HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: (id) => (id === project.id ? { assets: [], toolboxes: [], ...project } : null),
    skillsIndexFor: () => [], getProvider: (id) => rows[id], providerHeaders: () => ({}), autoRoles: () => roles,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => false,
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({ authn: { user: { id: 'synthetic-user', role: 'member' } }, workspace: { userId: 'synthetic-user' } }) },
    resolveTools: () => ({ tools: [], dropped: [] }), isWriteTool: () => false,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: (r) => ({ text: String(r) }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => 'synthetic-loaded', classifyFastOrSmart: classify, servedCatalogue: async () => catalogue, modelsInstalled: async () => catalogue, missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [], grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, awaitApproval: async () => 'deny', recordUsage() {}, recordToolUse() {}, executeToolCall: async () => '',
    json: (_res, status, payload) => { replies.push({ status, body: payload }); },
  });
  const history = [{ role: 'user', content: 'earlier question' }, { role: 'assistant', content: 'earlier answer' }];
  await handleChat(req, res, { projectId: project.id, chatId: 'fixture-chat', message: 'hello', history, ...body });
  const refusal = replies.find((r) => r.status === 400 || r.status === 409);
  const meta = replies.map((r) => r.sse || '').join('').match(/"type":"meta"[^}]*"model":"([^"]+)"/) || replies.map((r) => r.sse || '').join('').match(/"model":"([^"]+)"[^}]*"type":"meta"/);
  const sentModels = upstream.map((u) => { try { return JSON.parse(u.body).model; } catch { return undefined; } }).filter(Boolean);
  return { refusal, model: meta ? meta[1] : null, sentModels, upstreamUrls: upstream.map((u) => u.url), replies };
}

const MANUAL = { id: 'fixture-project', routing: 'manual', model: 'synthetic-project-model' };
const ROLES = { fast: 'synthetic-fast', smart: 'synthetic-smart' };

test('a manual chat model is honoured on a skills-ledger turn (the project holds another model)', async (t) => {
  const r = await send(t, { project: MANUAL, ledger: true, body: { routing: 'manual', model: 'synthetic-chat-model' } });
  assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
  assert.equal(r.model, 'synthetic-chat-model');
  assert.ok(r.sentModels.every((m) => m === 'synthetic-chat-model'), r.sentModels.join());
  // `model` alone means the same.
  const alone = await send(t, { project: MANUAL, ledger: true, body: { model: 'synthetic-chat-model' } });
  assert.equal(alone.model, 'synthetic-chat-model');
});

test('Auto chosen on the chat is true Auto in a project with a manual model', async (t) => {
  const r = await send(t, { project: MANUAL, roles: ROLES, body: { routing: 'auto', model: null } });
  assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
  assert.equal(r.model, 'synthetic-fast', 'the router picked Fast; the project model is not used');
  // Auto not set up: the loaded model answers, never the project's stale pick.
  const unset = await send(t, { project: MANUAL, roles: null, body: { routing: 'auto' } });
  assert.equal(unset.model, 'synthetic-loaded');
});

test('#4501: a project switched to Auto never answers with the model it had before', async (t) => {
  const leftover = { id: 'fixture-project', routing: 'auto', model: 'synthetic-project-model' };
  for (const req of [relayed(), relayed({ choiceHeader: false })]) {
    const unset = await send(t, { project: leftover, roles: null, req, body: {} });
    assert.equal(unset.refusal, undefined, JSON.stringify(unset.refusal));
    assert.equal(unset.model, 'synthetic-loaded', 'Auto not set up: the loaded model, not the leftover');
    assert.ok(!unset.sentModels.includes('synthetic-project-model'), unset.sentModels.join());
  }
  // A leftover that is no chat model is not read either: no 409 about a model nobody chose.
  const vectors = await send(t, { project: { ...leftover, model: 'synthetic-vectors' }, roles: null, body: {} });
  assert.equal(vectors.refusal, undefined, JSON.stringify(vectors.refusal));
  assert.equal(vectors.model, 'synthetic-loaded');
  // With Auto set up the router picks, as before; back on manual the same model answers again.
  assert.equal((await send(t, { project: leftover, roles: ROLES, body: {} })).model, 'synthetic-fast');
  assert.equal((await send(t, { project: { ...leftover, routing: 'manual' }, roles: null, body: {} })).model, 'synthetic-project-model');
  // Auto exists only on this box: a project on another provider keeps the model it names there.
  const cloud = await send(t, { project: { ...leftover, provider: 'cloud-a', model: 'cloud-only-model' }, roles: null, body: {} });
  assert.equal(cloud.refusal, undefined, JSON.stringify(cloud.refusal));
  assert.equal(cloud.model, 'cloud-only-model');
});

test('the provider-deferred turn: a chat choice runs on this box even when the project names a cloud provider', async (t) => {
  const cloud = { id: 'fixture-project', routing: 'manual', model: 'cloud-only-model', provider: 'cloud-a' };
  const r = await send(t, { project: cloud, body: { routing: 'manual', model: 'synthetic-chat-model' } });
  assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
  assert.equal(r.model, 'synthetic-chat-model');
  const auto = await send(t, { project: cloud, roles: ROLES, body: { routing: 'auto' } });
  assert.equal(auto.model, 'synthetic-fast');
});

test('no choice, or no header from the front, is exactly today\'s turn', async (t) => {
  const absent = await send(t, { project: MANUAL, ledger: true, body: {} });
  assert.equal(absent.model, 'synthetic-project-model');
  const cleared = await send(t, { project: MANUAL, body: { model: null } });
  assert.equal(cleared.model, 'synthetic-project-model', 'model:null is no choice');
  // Fields sent without the front's header (switch off, or a client's own header) are ignored.
  const noHeader = await send(t, { project: MANUAL, req: relayed({ choiceHeader: false }), body: { routing: 'manual', model: 'synthetic-chat-model' } });
  assert.equal(noHeader.model, 'synthetic-project-model');
  const clientHeader = await send(t, { project: MANUAL, req: relayed({ choiceHeader: false, clientHeader: true }), body: { routing: 'auto' }, roles: ROLES });
  assert.equal(clientHeader.model, 'synthetic-project-model');
  const invalidIgnored = await send(t, { project: MANUAL, req: relayed({ choiceHeader: false }), body: { routing: 'fast' } });
  assert.equal(invalidIgnored.refusal, undefined);
});

function metaOf(r) {
  for (const line of r.replies.map((x) => x.sse || '').join('').split('\n')) {
    const m = line.replace(/^data:\s*/, '').trim();
    if (!m.startsWith('{')) continue;
    try { const o = JSON.parse(m); if (o.type === 'meta') return o; } catch { /* not a whole event */ }
  }
  return null;
}

test('a chat model this server no longer serves falls back to Auto with a model_gone note, never a 409', async (t) => {
  const gone = await send(t, { project: MANUAL, roles: ROLES, ledger: true, body: { routing: 'manual', model: 'synthetic-gone-model' } });
  assert.equal(gone.refusal, undefined, JSON.stringify(gone.refusal));
  assert.equal(gone.model, 'synthetic-fast', 'Auto\'s pick answers, not the gone model and not the project\'s');
  assert.ok(!gone.sentModels.includes('synthetic-gone-model') && gone.sentModels.every((m) => m === 'synthetic-fast'), gone.sentModels.join()); // the harness's engine call may not be captured; meta.model above is the answer's model
  const note = { role: 'chat', was: 'synthetic-gone-model', now: 'synthetic-fast', why: 'model_gone' };
  const meta = metaOf(gone);
  assert.deepEqual(meta.fallbacks, [note]);
  assert.deepEqual(meta.routingDecision?.fallbacks ?? [note], [note], 'on the route too when the router left a decision');
  // Auto not set up: the loaded model answers and the note still says so.
  const unset = await send(t, { project: MANUAL, roles: null, body: { model: 'synthetic-gone-model' } });
  assert.equal(unset.refusal, undefined, JSON.stringify(unset.refusal));
  assert.equal(unset.model, 'synthetic-loaded');
  assert.deepEqual(metaOf(unset).fallbacks, [{ role: 'chat', was: 'synthetic-gone-model', now: 'synthetic-loaded', why: 'model_gone' }]);
  // A model that is served is no fallback.
  const served = await send(t, { project: MANUAL, roles: ROLES, body: { model: 'synthetic-chat-model' } });
  assert.equal(served.model, 'synthetic-chat-model');
  assert.equal(metaOf(served).fallbacks, undefined);
  // An unreadable catalogue cannot say a model is gone: the chosen model stays (as on the native path).
  const unreadable = await send(t, { project: MANUAL, catalogue: null, body: { model: 'synthetic-chat-model' } });
  assert.equal(unreadable.refusal, undefined, JSON.stringify(unreadable.refusal));
  assert.equal(unreadable.model, 'synthetic-chat-model');
  // No header: the field is ignored and nothing falls back.
  const noHeader = await send(t, { project: MANUAL, req: relayed({ choiceHeader: false }), body: { model: 'synthetic-gone-model' } });
  assert.equal(noHeader.model, 'synthetic-project-model');
  assert.equal(metaOf(noHeader).fallbacks, undefined);
});

test('a chat model that is served but failed to load falls back to Auto with the load_failed note (#3552), a missing file keeps model_gone', async (t) => {
  const catalogue = [...CATALOGUE, { name: 'synthetic-failed', failed: true }, { name: 'synthetic-nofile', missingFile: true, failed: true }];
  const note = (was, now, why = 'load_failed') => [{ role: 'chat', was, now, why }];
  // (a) a free chat (no project at all).
  const freeChat = await send(t, { project: { id: 'fixture-project' }, roles: ROLES, catalogue, body: { model: 'synthetic-failed' } });
  assert.equal(freeChat.refusal, undefined, JSON.stringify(freeChat.refusal));
  assert.equal(freeChat.model, 'synthetic-fast');
  assert.ok(!freeChat.sentModels.includes('synthetic-failed'), freeChat.sentModels.join());
  assert.deepEqual(metaOf(freeChat).fallbacks, note('synthetic-failed', 'synthetic-fast'));
  // (b) a project chat whose project names the failed model too, and the chat's override names it: never silent.
  const project = { id: 'fixture-project', routing: 'manual', model: 'synthetic-failed' };
  const override = await send(t, { project, roles: ROLES, catalogue, body: { routing: 'manual', model: 'synthetic-failed' } });
  assert.equal(override.refusal, undefined, JSON.stringify(override.refusal));
  assert.equal(override.model, 'synthetic-fast', 'Auto answers, not the failed model');
  assert.ok(!override.sentModels.includes('synthetic-failed'), override.sentModels.join());
  assert.deepEqual(metaOf(override).fallbacks, note('synthetic-failed', 'synthetic-fast'));
  // A model whose file is missing is gone too; routingDecision carries the note when the router left a decision.
  const nofile = await send(t, { project: MANUAL, roles: ROLES, catalogue, body: { model: 'synthetic-nofile' } });
  assert.deepEqual(metaOf(nofile).fallbacks, note('synthetic-nofile', 'synthetic-fast', 'model_gone'));
  assert.deepEqual(metaOf(nofile).routingDecision?.fallbacks ?? note('synthetic-nofile', 'synthetic-fast', 'model_gone'), note('synthetic-nofile', 'synthetic-fast', 'model_gone'));
  // The router's decision carries the note too (routingDecision.fallbacks), next to meta.fallbacks.
  const decided = await send(t, { project, roles: ROLES, catalogue, body: { model: 'synthetic-failed' },
    classify: async () => ({ role: 'fast', routingDecision: { status: 'ok', latencyMs: 1 } }) });
  assert.deepEqual(metaOf(decided).routingDecision.fallbacks, note('synthetic-failed', 'synthetic-fast'));
  assert.deepEqual(metaOf(decided).fallbacks, note('synthetic-failed', 'synthetic-fast'));
  // Auto not set up: the loaded model answers and the note names it.
  const unset = await send(t, { project: MANUAL, roles: null, catalogue, body: { model: 'synthetic-failed' } });
  assert.deepEqual(metaOf(unset).fallbacks, note('synthetic-failed', 'synthetic-loaded'));
  // R1: Auto settling on the very model that failed (it is also the Fast role): no 'was X, now X' note; the turn answers as X.
  const same = await send(t, { project, roles: { fast: 'synthetic-failed', smart: 'synthetic-smart' }, catalogue, body: { model: 'synthetic-failed' } });
  assert.equal(same.refusal, undefined, JSON.stringify(same.refusal));
  assert.equal(same.model, 'synthetic-failed');
  assert.equal(metaOf(same).fallbacks, undefined);
  assert.equal(metaOf(same).routingDecision?.fallbacks, undefined);
  // No note when the chosen model is healthy.
  assert.equal(metaOf(await send(t, { project, roles: ROLES, catalogue, body: { model: 'synthetic-chat-model' } })).fallbacks, undefined);
});

test('an embedding model is refused with chat_model_not_chat, not treated as gone', async (t) => {
  const vectors = await send(t, { project: MANUAL, roles: ROLES, body: { model: 'synthetic-vectors' } });
  assert.equal(vectors.refusal?.status, 409);
  assert.equal(vectors.refusal.body.code, 'chat_model_not_chat');
  assert.deepEqual(vectors.sentModels, []);
});

test('a served non-chat draft model (chatCapable=false, no labels) is refused with 409 chat_model_not_chat (#3571)', async (t) => {
  const catalogue = [
    ...CATALOGUE,
    { name: 'dspark-Inkling-2-Mini-Q8_0', labels: [], chatCapable: false },
    { name: 'dspark-failed-draft', labels: [], chatCapable: false, failed: true },
    { name: 'synthetic-chat-ok', labels: [], chatCapable: true },
  ];
  for (const name of ['dspark-Inkling-2-Mini-Q8_0', 'dspark-failed-draft']) {
    const r = await send(t, { project: MANUAL, roles: ROLES, catalogue, body: { model: name } });
    assert.equal(r.refusal?.status, 409, name);
    assert.equal(r.refusal.body.code, 'chat_model_not_chat', name);
    assert.deepEqual(r.sentModels, [], name);
  }
  const ok = await send(t, { project: MANUAL, roles: ROLES, catalogue, body: { model: 'synthetic-chat-ok' } });
  assert.equal(ok.refusal, undefined, JSON.stringify(ok.refusal));
  assert.equal(ok.model, 'synthetic-chat-ok');
  assert.ok(ok.sentModels.every((m) => m === 'synthetic-chat-ok'), ok.sentModels.join());
});

test('an invalid choice is a 400 with chat_model_invalid', async (t) => {
  for (const body of [{ routing: 'fast' }, { routing: 'manual' }, { routing: 'auto', model: 'm' }, { model: 5 }, { model: '' }, { model: 'm'.repeat(401) }]) {
    const r = await send(t, { project: MANUAL, body });
    assert.equal(r.refusal?.status, 400, JSON.stringify(body));
    assert.equal(r.refusal.body.code, 'chat_model_invalid', JSON.stringify(body));
  }
});

test('a project whose own manual chat model is gone, failed or missing-file falls back to Auto with a note (#3557)', async (t) => {
  const catalogue = [
    ...CATALOGUE,
    { name: 'synthetic-failed', failed: true },
    { name: 'synthetic-nofile', missingFile: true, failed: true },
    { name: 'dspark-Inkling-2-Mini-Q8_0', labels: [], chatCapable: false },
    { name: 'dspark-failed-draft', labels: [], chatCapable: false, failed: true },
  ];
  const note = (was, now, why) => [{ role: 'chat', was, now, why }];
  const manualProject = (model, extra = {}) => ({ id: 'fixture-project', routing: 'manual', model, ...extra });

  // Gone (unlisted), failed-to-load, and missing-file project manual models with no chat choice.
  for (const [model, why] of [
    ['synthetic-gone-model', 'model_gone'],
    ['synthetic-failed', 'load_failed'],
    ['synthetic-nofile', 'model_gone'],
  ]) {
    const r = await send(t, {
      project: manualProject(model),
      roles: ROLES,
      catalogue,
      body: {},
      classify: async () => ({ role: 'fast', routingDecision: { status: 'ok', latencyMs: 1 } }),
    });
    assert.equal(r.refusal, undefined, `${model}: ${JSON.stringify(r.refusal)}`);
    assert.equal(r.model, 'synthetic-fast', model);
    assert.ok(!r.sentModels.includes(model), `${model}: ${r.sentModels.join()}`);
    assert.deepEqual(metaOf(r).fallbacks, note(model, 'synthetic-fast', why), model);
    assert.deepEqual(metaOf(r).routingDecision?.fallbacks, note(model, 'synthetic-fast', why), model);
  }

  // Omitted routing field behaves as manual project and falls back too.
  const omittedRouting = await send(t, {
    project: { id: 'fixture-project', model: 'synthetic-gone-model' },
    roles: ROLES,
    catalogue,
    body: {},
  });
  assert.equal(omittedRouting.model, 'synthetic-fast');
  assert.deepEqual(metaOf(omittedRouting).fallbacks, note('synthetic-gone-model', 'synthetic-fast', 'model_gone'));

  // Auto not set up: the loaded model answers (never the project's broken model), and the note names it.
  const unset = await send(t, { project: manualProject('synthetic-failed'), roles: null, catalogue, body: {} });
  assert.equal(unset.refusal, undefined, JSON.stringify(unset.refusal));
  assert.equal(unset.model, 'synthetic-loaded');
  assert.deepEqual(metaOf(unset).fallbacks, note('synthetic-failed', 'synthetic-loaded', 'load_failed'));

  // Auto settling on the same failed model: no was-X-now-X note.
  const same = await send(t, {
    project: manualProject('synthetic-failed'),
    roles: { fast: 'synthetic-failed', smart: 'synthetic-smart' },
    catalogue,
    body: {},
  });
  assert.equal(same.refusal, undefined, JSON.stringify(same.refusal));
  assert.equal(same.model, 'synthetic-failed');
  assert.equal(metaOf(same).fallbacks, undefined);
  assert.equal(metaOf(same).routingDecision?.fallbacks, undefined);

  // Healthy project manual model and unreadable catalogue stay unchanged with no note.
  const healthy = await send(t, { project: manualProject('synthetic-project-model'), roles: ROLES, catalogue, body: {} });
  assert.equal(healthy.model, 'synthetic-project-model');
  assert.equal(metaOf(healthy).fallbacks, undefined);
  const unreadable = await send(t, { project: manualProject('synthetic-project-model'), roles: ROLES, catalogue: null, body: {} });
  assert.equal(unreadable.model, 'synthetic-project-model');
  assert.equal(metaOf(unreadable).fallbacks, undefined);

  // Project on routing=auto with a stale model field ignores the model and emits no fallback note.
  const autoProj = await send(t, { project: { id: 'fixture-project', routing: 'auto', model: 'synthetic-gone-model' }, roles: ROLES, catalogue, body: {} });
  assert.equal(autoProj.model, 'synthetic-fast');
  assert.equal(metaOf(autoProj).fallbacks, undefined);

  // Cloud provider project is not checked against the local catalogue and never falls back to local Auto.
  const cloud = await send(t, { project: manualProject('synthetic-cloud-model', { provider: 'cloud-a' }), roles: ROLES, catalogue, body: {} });
  assert.equal(cloud.model, 'synthetic-cloud-model');
  assert.equal(metaOf(cloud).fallbacks, undefined);

  // Non-chat models on a project (embedding and chatCapable=false drafts, even failed) still 409 chat_model_not_chat (#3571).
  for (const name of ['synthetic-vectors', 'dspark-Inkling-2-Mini-Q8_0', 'dspark-failed-draft']) {
    const r = await send(t, { project: manualProject(name), roles: ROLES, catalogue, body: {} });
    assert.equal(r.refusal?.status, 409, name);
    assert.equal(r.refusal.body.code, 'chat_model_not_chat', name);
    assert.deepEqual(r.sentModels, [], name);
  }

  // Flag OFF (no front choice header): unchanged — no fallback, no note, meta.model stays the broken model.
  for (const model of ['synthetic-gone-model', 'synthetic-failed', 'synthetic-nofile']) {
    const off = await send(t, {
      project: manualProject(model),
      roles: ROLES,
      catalogue,
      req: relayed({ choiceHeader: false }),
      body: {},
    });
    assert.equal(off.refusal, undefined, `${model}: ${JSON.stringify(off.refusal)}`);
    assert.equal(off.model, model, model);
    assert.equal(metaOf(off).fallbacks, undefined, model);
  }
});

test('a broken local project manual model stays local under cloud and hybrid routing modes (#3557, #3556)', async (t) => {
  const catalogue = [
    ...CATALOGUE,
    { name: 'synthetic-failed', failed: true },
    { name: 'synthetic-nofile', missingFile: true, failed: true },
  ];
  const makeRoutingModes = (mode) => ({
    enabled: () => true,
    settings: () => ({ mode, whenSensitive: 'local', cloud: { providerId: 'cloud-a', fast: 'cloud-fast', smart: 'cloud-smart' } }),
    sensitivity: async () => ({ sensitive: false, reason: 'ok' }),
    log() {},
    setChatFlags() {},
  });

  // Sanity check: an Auto project under cloud mode DOES route to cloud (proving the mock exercises cloud routing).
  const autoCloud = await send(t, {
    project: { id: 'fixture-project', routing: 'auto' },
    roles: ROLES,
    catalogue,
    routingModes: makeRoutingModes('cloud'),
    body: {},
  });
  assert.equal(autoCloud.refusal, undefined, JSON.stringify(autoCloud.refusal));
  assert.equal(autoCloud.model, 'cloud-fast');
  assert.equal(metaOf(autoCloud).routing?.route, 'cloud');

  // With a broken local manual project model, both cloud and hybrid modes stay on local Auto and never touch cloud.invalid.
  for (const mode of ['cloud', 'hybrid']) {
    for (const [model, why] of [
      ['synthetic-gone-model', 'model_gone'],
      ['synthetic-failed', 'load_failed'],
      ['synthetic-nofile', 'model_gone'],
    ]) {
      const r = await send(t, {
        project: { id: 'fixture-project', routing: 'manual', model },
        roles: ROLES,
        catalogue,
        routingModes: makeRoutingModes(mode),
        body: {},
      });
      assert.equal(r.refusal, undefined, `${mode}/${model}: ${JSON.stringify(r.refusal)}`);
      assert.equal(r.model, 'synthetic-fast', `${mode}/${model}`);
      assert.equal(metaOf(r).routing, undefined, `${mode}/${model}: must not enter cloud/hybrid routing modes`);
      assert.ok(!r.upstreamUrls.some((u) => u.includes('cloud.invalid')), `${mode}/${model}: ${r.upstreamUrls.join()}`);
      assert.deepEqual(metaOf(r).fallbacks, [{ role: 'chat', was: model, now: 'synthetic-fast', why }], `${mode}/${model}`);
    }
  }
});
