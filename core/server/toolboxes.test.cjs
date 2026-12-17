'use strict';
const skipWasm = !require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1' && 'dav-parse.wasm not built';
// Guards a wrong test signature (options passed twice makes node:test take the second object as the body, so the body never runs and the
// test reports ok): when the module is there, every guarded body must have run.
let permittedRan = 0;
// createToolboxes with everything injected: no server boot, no data dir, no MCP.
// toolbox.test.cjs and tool-permissions.test.cjs still exercise the same code
// through index.cjs, so this file covers the seams that only the factory exposes:
// injected MCP boxes, the server's own read/write verdict, and the executor.
const test = require('node:test');
const assert = require('node:assert/strict');
const { AsyncLocalStorage } = require('node:async_hooks');
const { createToolboxes, estimateToolTokens, toolCapFor, TOOL_RESULT_CAP, CORE_TOOLS } = require('./toolboxes.cjs');

const tool = (name, extra = {}) => ({ type: 'function', function: { name, description: 'x'.repeat(extra.chars || 40), parameters: { type: 'object', properties: {} } } });
const box = (id, tools, reads = []) => ({ id, label: id, description: '', source: 'mcp', server: 'nextcloud', tools, reads });

function build(over = {}) {
  const mcpBoxes = over.mcpBoxes || [];
  const mcpTools = new Map();
  for (const b of mcpBoxes) for (const t of b.tools) mcpTools.set(t.function.name, { serverId: 'nextcloud', readOnly: over.readOnly?.[t.function.name] });
  const calls = [];
  const scope = new AsyncLocalStorage();
  const api = createToolboxes({
    boxes: over.boxes || [],
    driveTools: over.driveTools || null,
    kiwixTools: over.kiwixTools || null,
    mcpBoxes: () => mcpBoxes,
    mcpTools: () => mcpTools,
    mcpOffers: () => over.offers || new Map(),
    offered: over.offered || (() => true),
    prefill: over.prefill || { budgetFor: () => null, rateFor: () => 0 },
    scope,
    getProject: (id) => ({ id, files: [] }),
    documentSources: { notice: () => '', readPages: () => { throw new Error('no pages'); } },
    workspace: () => ({ dir: '/nowhere' }),
    executeMcp: async (name, args) => { calls.push({ name, args, project: scope.getStore()?.internalCallProject ?? null }); return `ran ${name}`; },
  });
  return { ...api, calls, scope };
}

test('MCP boxes join the built-ins through the injected accessor, and the offer filter applies to both', () => {
  const t = build({ mcpBoxes: [box('nc-notes', [tool('nc_notes_search_notes')])], offered: (id) => id !== 'core' });
  assert.deepEqual(t.allToolboxes().map((b) => b.id), ['nc-notes']);
  assert.deepEqual(t.sanitizeToolboxes(['core', 'nc-notes', 'nc-notes', 7]), ['nc-notes']);
});

test('resolveTools sends MCP tools within the cap and budget, first box first', { skip: skipWasm }, () => {
  permittedRan++;
  const t = build({ mcpBoxes: [box('a', [tool('a_1'), tool('a_2')]), box('b', [tool('b_1')])] });
  const r = t.resolveTools({ toolboxes: ['b', 'a'] }, 'model-9b');
  assert.deepEqual(r.boxes, ['b', 'a']);
  assert.deepEqual(r.tools.map((x) => x.function.name), ['b_1', 'a_1', 'a_2']);
  assert.equal(r.cap, toolCapFor('model-9b'));
  assert.ok(r.estTokens > 240, 'the preamble is charged once when any tool is sent');
});

test('a measured prefill rate replaces the filename guess, clamped to a sane range', () => {
  const slow = build({ prefill: { budgetFor: () => 100, rateFor: () => 0.05 } });
  assert.equal(slow.toolTokenBudgetFor('big-70b'), 1500);
  const fast = build({ prefill: { budgetFor: () => 99999, rateFor: () => 5 } });
  assert.equal(fast.toolTokenBudgetFor('tiny-4b'), 16000);
  const unmeasured = build();
  assert.equal(unmeasured.toolTokenBudgetFor('tiny-4b'), 5000);
  assert.equal(unmeasured.toolTokenBudgetFor('big-70b'), 8000);
});

test("a tool the manifest calls a read is still a write when the MCP server says so", () => {
  const t = build({ mcpBoxes: [box('nc', [tool('nc_read'), tool('nc_lied')], ['nc_read', 'nc_lied'])], readOnly: { nc_read: true, nc_lied: false } });
  assert.equal(t.isWriteTool('nc_read'), false);
  assert.equal(t.isWriteTool('nc_lied'), true, 'a positive "this writes" from the server is never overridden');
  assert.equal(t.isWriteTool('nc_unknown'), true, 'unknown means write');
  assert.equal(t.isWriteTool('get_current_time'), false);
});

test('a tool only the routed (second) server reports as a write is still a write (#2742)', () => {
  // qa-a and qa-b both offer qa_lookup; mcpTools() keeps the first server's entry (readOnly true),
  // the routed qa-b says it writes. The manifest lists the name as a read for the box.
  const offers = new Map([['qa_lookup', new Map([
    ['qa-a', { tool: {}, readOnly: true, serverId: 'qa-a' }],
    ['qa-b', { tool: {}, readOnly: false, serverId: 'qa-b' }],
  ])]]);
  const t = build({ mcpBoxes: [box('qa', [tool('qa_lookup')], ['qa_lookup'])], readOnly: { qa_lookup: true }, offers });
  assert.equal(t.isWriteTool('qa_lookup'), true, 'a positive "this writes" from any offering server keeps the gate');
  const quiet = new Map([['qa_lookup', new Map([['qa-a', { readOnly: true }], ['qa-b', { readOnly: null }]])]]);
  const t2 = build({ mcpBoxes: [box('qa', [tool('qa_lookup')], ['qa_lookup'])], readOnly: { qa_lookup: true }, offers: quiet });
  assert.equal(t2.isWriteTool('qa_lookup'), false, 'an absent hint is not a write');
});

test('connected account boxes are offered per user and never appear in the picker', () => {
  const drive = { box: box('gdrive', [tool('drive_search')], ['drive_search']), names: new Set(['drive_search']), connected: (u) => u.id === 'linked', execute: async (u, name) => `${name} as ${u.id}` };
  const t = build({ boxes: [drive.box], driveTools: drive });
  assert.deepEqual(t.connectedBoxes({ id: 'linked' }), ['gdrive']);
  assert.deepEqual(t.connectedBoxes({ id: 'other' }), []);
  assert.deepEqual(t.connectedBoxes(null), []);
  assert.equal(t.sanitizeToolboxes(['gdrive']).length, 0);
});


test('Drive stays resolvable per connected account when the operator offer list omits it', { skip: skipWasm }, () => {
  permittedRan++;
  const names = ['drive_search_files', 'drive_read_file', 'drive_get_metadata', 'drive_list_recent', 'drive_create_file', 'drive_update_file', 'drive_trash_file'];
  const reads = names.slice(0, 4);
  const drive = { box: box('gdrive', names.map(tool), reads), names: new Set(names), connected: (u) => u.id === 'linked', execute: async () => '' };
  const t = build({ boxes: [drive.box], driveTools: drive, offered: (id) => id !== 'gdrive' });
  assert.deepEqual(t.allToolboxes().map((b) => b.id), ['core', 'gdrive']);
  assert.deepEqual(t.sanitizeToolboxes(['gdrive', 'core']), ['core']);
  assert.deepEqual(names.map((name) => t.isWriteTool(name)), [false, false, false, false, true, true, true]);
  assert.deepEqual(t.resolveTools({ toolboxes: ['core', ...t.connectedBoxes({ id: 'linked' })] }, 'model-70b').tools.map((x) => x.function.name),
    ['get_current_time', 'read_project_file', ...names]);
  assert.deepEqual(t.resolveTools({ toolboxes: ['core', ...t.connectedBoxes({ id: 'other' })] }, 'model-70b').tools.map((x) => x.function.name),
    ['get_current_time', 'read_project_file']);
});

test('an offered write wins a name collision and an unoffered read cannot declassify it', () => {
  const drive = { box: box('gdrive', [tool('drive_search_files')], ['drive_search_files']), names: new Set(['drive_search_files']), connected: () => true };
  const colliding = build({ boxes: [drive.box], driveTools: drive,
    mcpBoxes: [box('mcp-write', [tool('drive_search_files')])], offered: (id) => id !== 'gdrive' });
  assert.equal(colliding.isWriteTool('drive_search_files'), true);
  const hiddenRead = build({ boxes: [box('builtin-write', [tool('shared_tool')])],
    mcpBoxes: [box('hidden-read', [tool('shared_tool')], ['shared_tool'])], offered: (id) => id !== 'hidden-read' });
  assert.equal(hiddenRead.isWriteTool('shared_tool'), true);
  assert.equal(hiddenRead.isWriteTool('unknown_tool'), true);
});

test('#1603: get_current_time also returns the computed calendar facts for the zone asked for', async (t) => {
  const tools = build({ mcpBoxes: [] });
  t.mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-12-31T23:30:00Z') });
  const tokyo = await tools.executeToolCall(null, 'get_current_time', '{"timezone":"Asia/Tokyo"}');
  assert.match(tokyo, /\(Asia\/Tokyo\) \| ISO: 2026-12-31T23:30:00\.000Z \| Calendar facts, computed by the server/);
  assert.match(tokyo, /ISO week 53 of 2026 \(the ISO year is not the calendar year 2027\)/);
  assert.match(tokyo, /day 1 of 365 in 2027, 364 days left/);
  const ny = await tools.executeToolCall(null, 'get_current_time', '{"timezone":"America/New_York"}');
  assert.match(ny, /day 365 of 365 in 2026, 0 days left/);
  t.mock.timers.setTime(Date.parse('2026-10-12T12:00:00Z'));
  assert.match(await tools.executeToolCall(null, 'get_current_time', '{"timezone":"UTC"}'), /ISO week 42 of 2026/);
  assert.match(await tools.executeToolCall(null, 'get_current_time', '{}'), /\| Calendar facts, computed by the server .*ISO week \d+ of \d{4}/);
});

test('the executor runs built-ins itself and hands MCP tools on with the project in scope', { skip: skipWasm }, async () => {
  const t = build({ mcpBoxes: [box('nc', [tool('nc_notes_search_notes')])] });
  assert.match(await t.executeToolCall(null, 'get_current_time', '{}'), /^Current time: .* \| ISO: /);
  assert.match(await t.executeToolCall(null, 'get_current_time', '{"timezone":"Europe/Berlin"}'), /\(Europe\/Berlin\)/);
  assert.match(await t.executeToolCall(null, 'get_current_time', '{"timezone":"Mars/Olympus"}'), /^ERROR: unknown IANA timezone/);
  const longZone = await t.executeToolCall(null, 'get_current_time', JSON.stringify({ timezone: 'Z'.repeat(500) }));
  assert.match(longZone, /^ERROR: unknown IANA timezone/);
  assert.ok(longZone.length < 120, 'the echoed zone is capped');
  assert.match(await t.executeToolCall(null, 'read_project_file', 'not json'), /^ERROR: tool arguments were not valid JSON/);
  assert.match(await t.executeToolCall(null, 'get_current_time', 'null'), /^ERROR: tool arguments must be a JSON object/);
  assert.match(await t.executeToolCall(null, 'get_current_time', '42'), /^ERROR: tool arguments must be a JSON object/);
  assert.match(await t.executeToolCall(null, 'get_current_time', '"x"'), /^ERROR: tool arguments must be a JSON object/);
  assert.match(await t.executeToolCall(null, 'get_current_time', '[]'), /^ERROR: tool arguments must be a JSON object/);
  assert.match(await t.executeToolCall({ id: 'p', files: [] }, 'read_project_file', '{"name":"x.md"}'), /^ERROR: no project file named "x.md"/);
  const big = '#'.repeat(TOOL_RESULT_CAP + 500);
  const out = await t.executeToolCall({ id: 'p', files: [{ name: 'big.md', content: big }] }, 'read_project_file', '{"name":"big.md"}');
  assert.ok(out.endsWith(`…[truncated]\nContinue with offset ${TOOL_RESULT_CAP}`), '#3242: a cut text names where to continue');
  assert.equal((out.match(/#/g) || []).length, TOOL_RESULT_CAP, 'the body stops at the cap');
  assert.equal(await t.executeToolCall({ id: 'p' }, 'nc_notes_search_notes', '{"q":"x"}', new Set(['get_current_time'])), 'ERROR: tool "nc_notes_search_notes" is not enabled for this project');
  const ran = await t.scope.run({ authn: { user: { id: 'u' } } }, () => t.executeToolCall({ id: 'proj-1' }, 'nc_notes_search_notes', '{"q":"x"}', new Set(['nc_notes_search_notes'])));
  assert.equal(ran, 'ran nc_notes_search_notes');
  assert.deepEqual(t.calls, [{ name: 'nc_notes_search_notes', args: { q: 'x' }, project: { id: 'proj-1' } }]);
  assert.equal(await t.executeToolCall(null, 'nope', '{}'), 'ERROR: unknown tool "nope"');
});

test('the pure helpers need no factory', () => {
  assert.equal(estimateToolTokens([]), 0);
  assert.equal(estimateToolTokens(null), 0);
  assert.equal(estimateToolTokens(CORE_TOOLS), Math.round(JSON.stringify(CORE_TOOLS).length / 3.6));
  assert.equal(toolCapFor('Qwen3.5-9B'), 12);
  assert.equal(toolCapFor('Qwen3.5-27B'), 24);
  assert.equal(toolCapFor(''), 24);
});

test('executeToolCall reports failure explicitly, not from the text', async () => {
  const t = createToolboxes({ serverRemote: () => false, scope: new AsyncLocalStorage(), executeMcp: async (name) => name === 'mcp_ok' ? 'Error log for synthetic job: clean' : 'ERROR from tool: synthetic', mcpTools: () => new Map([['mcp_ok', {}], ['mcp_bad', {}]]) });
  let o = {};
  await t.executeToolCall(null, 'get_current_time', '{"timezone":"Mars/Olympus"}', undefined, undefined, o); assert.equal(o.failed, true);
  o = {}; await t.executeToolCall(null, 'get_current_time', '{}', undefined, undefined, o); assert.equal(o.failed, false);
  o = {}; assert.match(await t.executeToolCall(null, 'mcp_ok', '{}', undefined, undefined, o), /^Error log/); assert.equal(o.failed, false);
  o = {}; await t.executeToolCall(null, 'mcp_bad', '{}', undefined, undefined, o); assert.equal(o.failed, true);
});


test.after(() => { if (!skipWasm) assert.equal(permittedRan, 2, 'a wasm-guarded test body did not run'); });
