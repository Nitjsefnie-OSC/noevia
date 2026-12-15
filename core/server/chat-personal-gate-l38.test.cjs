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
  { id: 'web-crawl', tools: [tool('web_crawl')] },
  { id: 'diary', tools: [tool('diary_search')] },
  { id: 'nextcloud-files', tools: [tool('nc_list')] },
  { id: 'gdrive', tools: [tool('gdrive_list')] },
];

async function run(t, { message, projectToolboxes = ['core'], toolsMode = 'auto', turnToolboxes, spaceId, prefs, projectId = 'fixture-project', connected = [], webMode, webChip: chip, history, diaryEnabled = true }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-personal-gate-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  if (prefs) fs.writeFileSync(path.join(dir, 'account-preferences.json'), JSON.stringify({ tools: prefs }));
  const res = new EventEmitter(); res.writeHead = () => {}; res.write = () => {}; res.end = () => { res.writableEnded = true; res.emit('finish'); };
  let routed = null; const paths = [];
  const fetch = async () => ({ ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'ok' } }] }) + '\n\n'); })() });
  const user = { id: 'synthetic-user', role: 'member' };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {}, diaryEnabled: () => diaryEnabled },
    crypto: require('node:crypto'), path, fs, fetch, HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: user.id, dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: projectId, model: 'answer-model', assets: [], toolboxes: projectToolboxes, toolsMode }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => false, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => { routed = [...ids]; return { ids, routed: false, narrowed: false }; } }, DEFAULT_TOOLBOXES: ['core'],
    CONNECTOR_BOXES: new Set(['gdrive']), connectedBoxes: () => connected,
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({ authn: { user } }) },
    resolveTools: (project, _m, blocked) => ({ tools: BOXES.filter((b) => project.toolboxes.includes(b.id)).flatMap((b) => b.tools).filter((x) => !blocked(x.function.name)), dropped: [] }),
    isWriteTool: () => false, recordChatPath: (e) => paths.push(e),
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => BOXES, executeToolCall: async () => 'unused', grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, awaitApproval: async () => 'deny', recordUsage() {}, recordToolUse() {},
  });
  await handleChat({}, res, { projectId, chatId: 'fixture-chat', message, ...(spaceId ? { spaceId } : {}), ...(spaceId === 'diary-extras' ? { extrasEnabled: true, sessionId: 's1' } : {}), ...(turnToolboxes ? { turnToolboxes } : {}), ...(chip === undefined ? {} : { webChip: chip }), ...(webMode ? { webMode } : {}), ...(history ? { history } : {}) }, { user });
  return { routed, paths };
}
const personal = (ids) => (ids || []).filter((id) => id === 'diary' || id === 'gdrive' || id.startsWith('nextcloud-'));

test('outside the Diary, wording alone never brings a personal box', async (t) => {
  for (const message of ['list my files', 'search my diary for last week', 'what is in my Nextcloud files and my diary']) {
    const f = await run(t, { message });
    assert.deepEqual(personal(f.routed), [], message);
  }
});

test('a project list, a turn pick or a saved opt-in each bring the box back', async (t) => {
  assert.deepEqual(personal((await run(t, { message: 'hello', toolsMode: 'manual', projectToolboxes: ['core', 'nextcloud-files'] })).routed), ['nextcloud-files']);
  assert.deepEqual(personal((await run(t, { message: 'hello', turnToolboxes: ['nextcloud-files'] })).routed), ['nextcloud-files']);
  const saved = await run(t, { message: 'list my files', prefs: { personal: ['nextcloud-files'] } });
  assert.deepEqual(personal(saved.routed), ['nextcloud-files'], 'the saved opt-in lets the wording add it');
  assert.deepEqual(personal((await run(t, { message: 'list my files and check my diary', prefs: { personal: ['nextcloud-files'] } })).routed), ['nextcloud-files'], 'only the box that was opted in');
});

test('a connected Drive is not a pick: it is offered only to a person who opted in', async (t) => {
  assert.deepEqual(personal((await run(t, { message: 'hello', connected: ['gdrive'] })).routed), [], 'automatic project');
  assert.deepEqual(personal((await run(t, { message: 'hello', toolsMode: 'manual', connected: ['gdrive'] })).routed), [], 'manual project');
  assert.deepEqual(personal((await run(t, { message: 'hello', connected: ['gdrive'], prefs: { personal: ['gdrive'] } })).routed), ['gdrive']);
});

test('the Diary keeps its default: personal boxes are not gated there', async (t) => {
  const f = await run(t, { message: 'search my diary', spaceId: 'diary-extras' });
  assert.ok(f.routed.includes('diary'));
  assert.ok((await run(t, { message: 'search my diary', spaceId: 'diary-extras' })).routed.includes('diary'));
});

// T2 H1: only the real Diary (its own space, for an account with the add-on on) is a Diary context.
test('a made-up spaceId that starts with "diary" is no Diary: no personal box, add-on on or off', async (t) => {
  for (const spaceId of ['diary-spoof', 'diary-main', 'diary ', 'diaryX']) {
    for (const diaryEnabled of [true, false]) {
      const f = await run(t, { message: 'list my files and search my diary', spaceId, diaryEnabled, connected: ['gdrive'] });
      assert.deepEqual(personal(f.routed), [], `${spaceId} diaryEnabled=${diaryEnabled}`);
      assert.deepEqual(f.paths[0].diary, false, 'the path log says it is no Diary');
    }
  }
  const DIARY_PROJECT = require('./diary-extras.cjs').PROJECT_ID;
  // The Diary project of an account without the add-on is no Diary context (its connected Drive is not offered); with it, it is.
  assert.deepEqual(personal((await run(t, { message: 'hello', projectId: DIARY_PROJECT, diaryEnabled: false, connected: ['gdrive'] })).routed), []);
  assert.deepEqual(personal((await run(t, { message: 'hello', projectId: DIARY_PROJECT, diaryEnabled: true, connected: ['gdrive'] })).routed), ['gdrive']);
  assert.deepEqual(web(await run(t, { message: WEB, webMode: 'auto', spaceId: 'diary-spoof' })), ['web-search'], 'a spoofed space does not close the automatic web either');
});

// T2 M1: a project's old list counts as a pick only in Manual mode.
test('a project switched to Automatic keeps its old list, which is no pick', async (t) => {
  const stale = { projectToolboxes: ['core', 'nextcloud-files'] };
  assert.deepEqual(personal((await run(t, { message: 'list my files', toolsMode: 'auto', ...stale })).routed), []);
  assert.deepEqual(personal((await run(t, { message: 'hello', toolsMode: 'manual', ...stale })).routed), ['nextcloud-files'], 'a Manual project still lists it');
});

test('a saved "off" removes a box even when the project lists it; core stays; the web chip still wins for web', async (t) => {
  const off = await run(t, { message: 'hello', projectToolboxes: ['core', 'web-search', 'nextcloud-files'], prefs: { off: ['web-search', 'nextcloud-files', 'core'] } });
  assert.deepEqual(off.routed, ['core']);
  const chip = await run(t, { message: 'hello', turnToolboxes: ['web-search'], webChip: true, prefs: { off: ['web-search'] } });
  assert.ok(chip.routed.includes('web-search'), 'an explicit chip-on overrides the saved opt-out');
});

test('every Node turn reports its path, with no text', async (t) => {
  const f = await run(t, { message: 'a private sentence that must not be logged', spaceId: 'diary-extras' });
  assert.equal(f.paths.length, 1);
  assert.deepEqual(f.paths[0], { path: 'node', diary: true, compact: false });
  assert.equal(JSON.stringify(f.paths).includes('private sentence'), false);
});

// ── the web choice on a Node turn (webMode on / off / auto, as the Rust front's web_need::web_choice) ──────────────────

const WEB = 'what is the weather in Osaka today';
const web = (r) => (r.routed || []).filter((id) => id === 'web-search' || id === 'web-crawl');

test('webMode on opens the web search box, even for a message that needs none and past a saved opt-out', async (t) => {
  assert.deepEqual(web(await run(t, { message: 'summarise this paragraph', webMode: 'on' })), ['web-search']);
  assert.deepEqual(web(await run(t, { message: 'summarise this paragraph', webMode: 'on', prefs: { off: ['web-search'] } })), ['web-search']);
});

test('webMode off removes every web box, a saved one too, except one the message @ mentions', async (t) => {
  const saved = { toolsMode: 'manual', projectToolboxes: ['core', 'web-search', 'web-crawl'] };
  assert.deepEqual(web(await run(t, { message: WEB, webMode: 'off', ...saved })), []);
  assert.deepEqual(web(await run(t, { message: WEB, webMode: 'off', webChip: true, ...saved })), [], 'webMode beats the older chip');
  assert.deepEqual(web(await run(t, { message: `@web-crawl ${WEB}`, webMode: 'off', ...saved })), ['web-crawl']);
  assert.deepEqual(web(await run(t, { message: WEB, prefs: { off: ['web-search'] }, ...saved })), [], 'the saved opt-out is off');
});

test('webMode auto (or none): the web opens only where the rules call for it, never in the Diary, and the older chip OFF is no choice', async (t) => {
  assert.deepEqual(web(await run(t, { message: WEB, webMode: 'auto' })), ['web-search']);
  assert.deepEqual(web(await run(t, { message: WEB })), ['web-search'], 'no mode at all is automatic');
  assert.deepEqual(web(await run(t, { message: WEB, webChip: false })), ['web-search'], 'chip OFF is not a choice');
  assert.deepEqual(web(await run(t, { message: 'summarise this paragraph', webMode: 'auto' })), []);
  assert.deepEqual(web(await run(t, { message: 'how did the Lakers do last night', webMode: 'auto' })), [], 'what only a model could judge is closed on Node');
  assert.deepEqual(web(await run(t, { message: WEB, webMode: 'auto', spaceId: 'diary-extras' })), [], 'never in the Diary on its own');
  assert.deepEqual(web(await run(t, { message: 'what is in my notes about the weather', webMode: 'auto' })), []);
  assert.deepEqual(web(await run(t, { message: WEB, webMode: 'on', spaceId: 'diary-extras' })), ['web-search'], 'the person\'s own choice');
});

test('an automatic "no" closes a project\'s saved web boxes, and an older client\'s pick still opens one', async (t) => {
  const saved = { toolsMode: 'manual', projectToolboxes: ['core', 'web-search', 'web-crawl'] };
  assert.deepEqual(web(await run(t, { message: 'summarise this paragraph', webMode: 'auto', ...saved })), []);
  assert.deepEqual(web(await run(t, { message: 'summarise this paragraph', turnToolboxes: ['web-search'], ...saved })).sort(), ['web-crawl', 'web-search']);
});

// T2 M2: Off keeps only a box that is already selected AND `@` mentioned; Automatic never adds one for a mention.
test('webMode off with an @ mention keeps a selected box but never lets Automatic add one', async (t) => {
  const AT = `@web-search ${WEB}`;
  assert.deepEqual(web(await run(t, { message: AT, webMode: 'off' })), [], 'an Automatic project: nothing selected, nothing added');
  assert.deepEqual(web(await run(t, { message: AT, webMode: 'off', toolsMode: 'manual', projectToolboxes: ['core', 'web-search'] })), ['web-search'], 'a selected box survives its own mention');
  assert.deepEqual(web(await run(t, { message: `@web_search ${WEB}`, webMode: 'off', toolsMode: 'manual', projectToolboxes: ['core', 'web-search'] })), ['web-search'], 'a mention of one of its tools counts');
  assert.deepEqual(web(await run(t, { message: `@web_search ${WEB}`, webMode: 'off' })), [], 'and adds nothing on Automatic');
});

// T2 H3/L2: a follow-up inherits the web from a recent web search result, and not past a private tool result.
test('a follow-up inherits the web from a recent web search result, not past a private one', async (t) => {
  const saved = { toolsMode: 'manual', projectToolboxes: ['core', 'web-search'] };
  const hist = (name) => [{ role: 'user', content: 'Find that for me please.' }, { role: 'tool', name, content: 'synthetic' }];
  assert.deepEqual(web(await run(t, { message: 'and tomorrow?', history: hist('web_search'), ...saved })), ['web-search']);
  assert.deepEqual(web(await run(t, { message: 'and tomorrow?', history: hist('diary_search'), ...saved })), []);
  assert.deepEqual(web(await run(t, { message: 'and tomorrow?', history: hist('nc_list'), ...saved })), []);
  assert.deepEqual(web(await run(t, { message: 'and tomorrow?', history: hist('web_search'), webMode: 'off', ...saved })), []);
});
