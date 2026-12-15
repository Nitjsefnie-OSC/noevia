'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}

// #3492 (live QA): with the account's Nextcloud connection not usable (Settings showed it disconnected), a chat whose
// tool list named the Nextcloud Files box was still offered nc_webdav_list_directory; the model called it and got
// only an error. A box on the Nextcloud MCP server now reaches a turn only when the account's own Nextcloud
// connection is usable (the check Automatic already made, tools-mode.cjs createAutomaticToolsReady), whichever way
// the box was chosen: the project's hand-picked list, the composer's per-turn pick, or Automatic.
// The harness is chat-automatic-tools-1550.test.cjs's (the real toolbox resolver and tool gate; synthetic boxes,
// model and provider; no network).

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const { createToolboxes } = require('./toolboxes.cjs');
const { createToolGate } = require('./tool-gate.cjs');
const { estimateToolTokens } = require('./toolboxes.cjs');

const fn = (name, description, properties = {}, required = []) => ({ type: 'function', function: { name, description, parameters: { type: 'object', properties, required } } });
// Synthetic MCP boxes shaped like the curated manifest (an id, its server, its tools and which are reads).
const WEB = { id: 'web-search', server: 'synthetic-search', label: 'Web search', description: 'Search the web.', source: 'mcp',
  tools: [fn('tavily_search', 'Search the web.', { query: { type: 'string' } }, ['query']), fn('tavily_extract', 'Read a page.', { urls: { type: 'array', items: { type: 'string' } } }, ['urls'])],
  reads: ['tavily_search', 'tavily_extract'] };
const NC_FILES = { id: 'nextcloud-files', server: 'nextcloud', label: 'Nextcloud Files', description: 'Browse files.', source: 'mcp',
  tools: [fn('nc_webdav_list_directory', 'List a folder.', { path: { type: 'string' } }), fn('nc_webdav_delete_resource', 'Delete a file.', { path: { type: 'string' } }, ['path'])],
  reads: ['nc_webdav_list_directory'] };
const NC_NOTES = { id: 'nextcloud-notes', server: 'nextcloud', label: 'Nextcloud Notes', description: 'Notes.', source: 'mcp',
  tools: [fn('nc_notes_search_notes', 'Search notes.', { query: { type: 'string' } })], reads: ['nc_notes_search_notes'] };
// A box the message "check my mail inbox" names (nextcloud-mail) but that holds writes only: Automatic never adds it.
const MAIL_WRITES_ONLY = { id: 'nextcloud-mail', server: 'nextcloud', label: 'Nextcloud Mail', description: 'Mail.', source: 'mcp',
  tools: [fn('nc_mail_send_message', 'Send an email.', { to: { type: 'string' } }, ['to'])], reads: [] };
const DRIVE_BOX = { id: 'gdrive', label: 'Google Drive', description: 'Drive.', source: 'builtin', tools: [fn('drive_search_files', 'Search Drive.', { query: { type: 'string' } })], reads: ['drive_search_files'] };

const ROLES = { fast: 'fast-model', smart: 'smart-model' };
const toolCall = (name, args) => ({ choices: [{ delta: { tool_calls: [{ index: 0, id: `call-${name}`, type: 'function', function: { name, arguments: JSON.stringify(args) } }] }, finish_reason: 'tool_calls' }] });
const AUTO_PROJECT = { id: 'fixture-project', name: 'Synthetic', routing: 'auto', toolsMode: 'auto', toolboxes: ['core'], assets: [], files: [] };
const MANUAL_PROJECT = { ...AUTO_PROJECT, toolsMode: 'manual', toolboxes: ['core'] };

const stream = (...frames) => ({ ok: true, body: (async function* () { for (const f of frames) yield Buffer.from('data: ' + JSON.stringify(f) + '\n\n'); })() });

/**
 * One chat turn. `route` is what Auto picks (fast or smart); `project` null is a free chat with no attachments;
 * `nextcloudReady` is whether this account's Nextcloud connection is usable; `driveConnected` whether its Drive is.
 */
async function run(t, { message, route = 'fast', project = AUTO_PROJECT, nextcloudReady = true, driveConnected = false,
  boxes = [WEB, NC_FILES, NC_NOTES, MAIL_WRITES_ONLY], router = null, provider = { id: 'default', baseUrl: 'http://default.invalid' },
  roles = ROLES, toolBudget = null, gateOn = true, chatWide = false, replies = null, webMode = undefined } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-automatic-tools-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const events = [], res = new EventEmitter();
  res.writeHead = () => {}; res.write = (line) => { if (String(line).startsWith('data: ')) events.push(JSON.parse(String(line).slice(6))); };
  res.end = () => { res.writableEnded = true; res.emit('finish'); };
  const requests = [], ran = [], gateOffered = [], approvals = [];
  // `replies`: the model's answer per request (a frame); after the list, plain text.
  const fetch = async (url, init) => {
    requests.push({ url: String(url), body: JSON.parse(init.body) });
    const scripted = replies && replies[requests.length - 1];
    return stream(scripted || { choices: [{ delta: { content: 'synthetic reply' } }] });
  };
  const toolboxes = createToolboxes({
    boxes: [DRIVE_BOX],
    driveTools: { names: new Set(['drive_search_files']), connected: () => driveConnected, execute: async () => 'synthetic drive result' },
    mcpBoxes: () => boxes, mcpTools: () => new Map(), offered: () => true,
    prefill: { budgetFor: () => toolBudget, rateFor: () => 1 },
  });
  const gate = createToolGate({ enabled: () => true, decide: async () => ({ selected: 'none' }), isWriteTool: toolboxes.isWriteTool, warn: () => {} });
  const toolGate = !gateOn ? null : { ...gate, evaluate: async (text, tools, ...rest) => { gateOffered.push(tools.map((x) => x.function.name)); return gate.evaluate(text, tools, ...rest); } };
  const user = { id: 'synthetic-user', role: 'member' };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: Object.values(roles).map((name) => ({ model_name: name, loaded: true, backend_alive: true, recipe_options: { ctx_size: 32768 } })) } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {}, diaryEnabled: () => false }, crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange, toolGate,
    currentWorkspace: () => ({ userId: user.id, dir, assetDir: () => '/synthetic-only' }),
    getProject: () => project, getProvider: () => provider, providerHeaders: () => ({}),
    // A ChatGPT connection that this account owns and that is connected (the provider egress rules decide the rest).
    chatgptOAuth: { status: () => ({ state: 'connected' }), fetchFor: () => fetch }, chatgptEnabled: () => true,
    autoRoles: () => ({ ...roles }), classifyFastOrSmart: async () => route, servedCatalogue: async () => [], modelsInstalled: async () => [],
    missingRoles: () => [], staleRolesError: () => null, lastLoadedModel: () => roles.fast,
    skillsIndexFor: () => [], visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
    chatToolRouter: router || { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: toolboxes.DEFAULT_TOOLBOXES, CONNECTOR_BOXES: toolboxes.CONNECTOR_BOXES, connectedBoxes: toolboxes.connectedBoxes,
    allToolboxes: toolboxes.allToolboxes, resolveTools: toolboxes.resolveTools, isWriteTool: toolboxes.isWriteTool,
    automaticToolsReady: () => (box) => box.server !== 'nextcloud' || nextcloudReady,
    // As the real policy with nothing stored (tool-policy.cjs): a read runs, a write asks.
    toolPolicy: { mode: (_user, _name, isWrite) => (isWrite ? 'ask' : 'allow') }, requestScope: { getStore: () => ({ authn: { user }, workspace: { userId: user.id } }) },
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: (text) => ({ text: String(text) }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => chatWide, recordUsage() {}, recordToolUse() {},
    executeToolCall: async (_project, name) => { ran.push(name); return `synthetic result of ${name}`; },
    awaitApproval: async (request) => { approvals.push(request); return 'decline'; },
  });
  await handleChat({}, res, project
    ? { projectId: project.id, chatId: 'fixture-chat', message, ...(webMode ? { webMode } : {}) }
    : { spaceId: 'free', chatId: 'fixture-free-chat', message }, { user });
  const first = requests[0]?.body || {};
  return {
    events, requests, ran, gateOffered, approvals,
    pending: events.filter((e) => e.type === 'tool_pending').map((e) => e.name),
    model: first.model,
    tools: (first.tools || []).map((x) => x.function.name),
    toolChoice: first.tool_choice?.function?.name || null,
    route: events.find((e) => e.type === 'meta')?.route,
    scope: events.find((e) => e.type === 'tools_scope'),
    system: (first.messages || []).filter((m) => m.role === 'system').map((m) => m.content).join('\n'),
  };
}


const NC_PROJECT = { ...MANUAL_PROJECT, toolboxes: ['core', 'nextcloud-files'] };
const LIST = 'List my files.';

test('#3492: a hand-picked Nextcloud box is not offered while the account\'s Nextcloud connection is not usable', async (t) => {
  const r = await run(t, { message: LIST, project: NC_PROJECT, nextcloudReady: false, gateOn: false });
  assert.ok(r.requests.length > 0, 'the turn still runs');
  assert.ok(!r.tools.some((n) => n.startsWith('nc_')), `no nc_* tool is offered (got ${r.tools.join(', ')})`);
  assert.ok(r.tools.includes('get_current_time'), 'the rest of the list stays');
  assert.deepEqual(r.ran, []);
});

test('#3492: the same hand-picked box is offered once the connection is usable', async (t) => {
  const r = await run(t, { message: LIST, project: NC_PROJECT, nextcloudReady: true, gateOn: false });
  assert.ok(r.tools.includes('nc_webdav_list_directory'), `got ${r.tools.join(', ')}`);
});

test('#3492: every Nextcloud box of the list is dropped while not usable', async (t) => {
  const r = await run(t, { message: 'Show the synthetic folder.', project: { ...NC_PROJECT, toolboxes: ['core', 'nextcloud-files', 'nextcloud-notes'] }, nextcloudReady: false, gateOn: false });
  assert.ok(!r.tools.some((n) => n.startsWith('nc_')), `got ${r.tools.join(', ')}`);
});

test('#3492: boxes on other servers are untouched when Nextcloud is not usable', async (t) => {
  const r = await run(t, { message: LIST, project: { ...MANUAL_PROJECT, toolboxes: ['core', 'web-search', 'nextcloud-files'] }, nextcloudReady: false, gateOn: false, webMode: 'on' });
  assert.ok(r.tools.includes('tavily_search'));
  assert.ok(!r.tools.some((n) => n.startsWith('nc_')));
});
