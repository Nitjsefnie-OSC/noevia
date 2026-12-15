'use strict';
// Needs dav-parse.wasm (see chat-turn-toolboxes.test.cjs). Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// L38 F8 (follow-up to #3960): on a Node-deferred turn a personal toolbox (Diary, storage, Drive, Nextcloud) is
// offered only from a project list, a turn pick, a saved opt-in or the Diary: never from the message's wording.
// Also: every Node turn reports its path. Synthetic fixtures; the model is a fake that answers once.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');

const tool = (name) => ({ type: 'function', function: { name } });
const BOXES = [
  { id: 'core', tools: [tool('core_time')] },
  { id: 'web-search', tools: [tool('web_search')] },
  { id: 'diary', tools: [tool('diary_search')] },
  { id: 'nextcloud-files', tools: [tool('nc_list')] },
];

async function run(t, { message, projectToolboxes = ['core'], toolsMode = 'auto', turnToolboxes, spaceId, webChip, prefs, projectId = 'fixture-project' }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-personal-gate-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  if (prefs) fs.writeFileSync(path.join(dir, 'account-preferences.json'), JSON.stringify({ tools: prefs }));
  const res = new EventEmitter(); res.writeHead = () => {}; res.write = () => {}; res.end = () => { res.writableEnded = true; res.emit('finish'); };
  let routed = null; const paths = [];
  const fetch = async () => ({ ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'ok' } }] }) + '\n\n'); })() });
  const user = { id: 'synthetic-user', role: 'member' };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {}, diaryEnabled: () => true },
    crypto: require('node:crypto'), path, fs, fetch, HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: user.id, dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: projectId, model: 'answer-model', assets: [], toolboxes: projectToolboxes, toolsMode }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => false, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => { routed = [...ids]; return { ids, routed: false, narrowed: false }; } }, DEFAULT_TOOLBOXES: ['core'],
    CONNECTOR_BOXES: new Set(['gdrive']), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({ authn: { user } }) },
    resolveTools: (project, _m, blocked) => ({ tools: BOXES.filter((b) => project.toolboxes.includes(b.id)).flatMap((b) => b.tools).filter((x) => !blocked(x.function.name)), dropped: [] }),
    isWriteTool: () => false, recordChatPath: (e) => paths.push(e),
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => BOXES, executeToolCall: async () => 'unused', grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, awaitApproval: async () => 'deny', recordUsage() {}, recordToolUse() {},
  });
  await handleChat({}, res, { projectId, chatId: 'fixture-chat', message, ...(spaceId ? { spaceId } : {}), ...(turnToolboxes ? { turnToolboxes } : {}), ...(webChip === undefined ? {} : { webChip }) });
  return { routed, paths };
}
const personal = (ids) => (ids || []).filter((id) => id === 'diary' || id.startsWith('nextcloud-'));

test('outside the Diary, wording alone never brings a personal box', async (t) => {
  for (const message of ['list my files', 'search my diary for last week', 'what is in my Nextcloud files and my diary']) {
    const f = await run(t, { message });
    assert.deepEqual(personal(f.routed), [], message);
  }
});

test('a project list, a turn pick or a saved opt-in each bring the box back', async (t) => {
  assert.deepEqual(personal((await run(t, { message: 'hello', projectToolboxes: ['core', 'nextcloud-files'] })).routed), ['nextcloud-files']);
  assert.deepEqual(personal((await run(t, { message: 'hello', turnToolboxes: ['nextcloud-files'] })).routed), ['nextcloud-files']);
  const saved = await run(t, { message: 'list my files', prefs: { personal: ['nextcloud-files'] } });
  assert.deepEqual(personal(saved.routed), ['nextcloud-files'], 'the saved opt-in lets the wording add it');
  assert.deepEqual(personal((await run(t, { message: 'list my files and check my diary', prefs: { personal: ['nextcloud-files'] } })).routed), ['nextcloud-files'], 'only the box that was opted in');
});

test('the Diary keeps its default: personal boxes are not gated there', async (t) => {
  const f = await run(t, { message: 'search my diary', spaceId: 'diary-main' });
  assert.ok(f.routed.includes('diary'));
});

test('a saved "off" removes a box even when the project lists it; core stays; the web chip still wins for web', async (t) => {
  const off = await run(t, { message: 'hello', projectToolboxes: ['core', 'web-search', 'nextcloud-files'], prefs: { off: ['web-search', 'nextcloud-files', 'core'] } });
  assert.deepEqual(off.routed, ['core']);
  const chip = await run(t, { message: 'hello', turnToolboxes: ['web-search'], webChip: true, prefs: { off: ['web-search'] } });
  assert.ok(chip.routed.includes('web-search'), 'an explicit chip-on overrides the saved opt-out');
});

test('every Node turn reports its path, with no text', async (t) => {
  const f = await run(t, { message: 'a private sentence that must not be logged', spaceId: 'diary-main' });
  assert.equal(f.paths.length, 1);
  assert.deepEqual(f.paths[0], { path: 'node', diary: true, compact: false });
  assert.equal(JSON.stringify(f.paths).includes('private sentence'), false);
});
