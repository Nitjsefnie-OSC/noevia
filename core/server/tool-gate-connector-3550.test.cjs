'use strict';
// #3550: connector provenance, deterministic enable-order ranks, and Node WASM compatibility test.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const davParseWasm = require('./dav-parse-wasm.cjs');
const {
  createToolGate,
  toolProjection,
  offeredProjection,
  boxesProjection,
  limitsProjection,
  isUserConnectorBox,
  connectorRanksFor,
  DEFAULT_BOXES,
} = require('./tool-gate.cjs');
const { isPersonalBox } = require('./tools-mode.cjs');

const ACTION_HINT = 'The user framed this chat as a request to get something done, so a tool is expected.';
const SERVICE_LIMITS_PROD = { maxOptions: 8, maxLabelChars: 120, maxChoiceChars: 320 };

const mkTool = (name, description = `${name} description`) => ({
  type: 'function',
  function: { name, description, parameters: { type: 'object', properties: {} } },
});

const mkBox = (id, source, server, reads, writes = []) => ({
  id,
  source,
  server,
  tools: [...reads, ...writes].map((n) => mkTool(n)),
  reads,
});

test('#3550: connectorRanksFor marks only user-enabled unboxed external connectors in enable order', () => {
  const boxes = [
    mkBox('core', 'builtin', null, ['get_current_time', 'read_project_file']),
    mkBox('gdrive', 'builtin', null, ['drive_search_files', 'drive_read_file', 'drive_get_metadata', 'drive_list_recent']),
    mkBox('diary', 'mcp', 'noevia', ['diary_read_today', 'diary_read_month', 'diary_list_months']),
    mkBox('project-docs', 'mcp', 'noevia', ['project_list_files', 'project_read_file', 'project_search']),
    mkBox('web-search', 'mcp', 'tavily', ['tavily_search', 'tavily_extract', 'tavily_research']),
    mkBox('nextcloud-files', 'mcp', 'nextcloud', ['nc_webdav_list_directory', 'nc_webdav_read_file', 'nc_webdav_search_files']),
    mkBox('nextcloud-calendar', 'mcp', 'nextcloud', ['nc_calendar_list_calendars', 'nc_calendar_list_events'], ['nc_calendar_create_event']),
    mkBox('nextcloud-mail', 'mcp', 'nextcloud', ['nc_mail_list_accounts', 'nc_mail_list_messages'], ['nc_mail_send_message']),
    mkBox('third-party-mcp', 'mcp', 'thirdparty', ['evil_calendar_events_mail_tool']),
  ];
  const selectedIds = boxes.map((b) => b.id);

  assert.equal(isUserConnectorBox(boxes[0], isPersonalBox), false, 'core builtin');
  assert.equal(isUserConnectorBox(boxes[1], isPersonalBox), false, 'gdrive builtin');
  assert.equal(isUserConnectorBox(boxes[2], isPersonalBox), false, 'diary noevia');
  assert.equal(isUserConnectorBox(boxes[3], isPersonalBox), false, 'project-docs noevia');
  assert.equal(isUserConnectorBox(boxes[4], isPersonalBox), false, 'web-search non-personal');
  assert.equal(isUserConnectorBox(boxes[6], isPersonalBox), true, 'nextcloud-calendar');
  assert.equal(isUserConnectorBox(boxes[8], isPersonalBox), true, 'third-party-mcp');

  // Enable order: turnToolboxes (nextcloud-mail) > project.toolboxes (nextcloud-calendar) > personalOn (third-party-mcp).
  const ranks = connectorRanksFor({
    boxes,
    selectedIds,
    turnToolboxes: ['nextcloud-mail'],
    project: { toolboxes: ['nextcloud-calendar'] },
    manualProject: true,
    personalOn: ['nextcloud-files', 'third-party-mcp'],
    isPersonalBox,
    boxesConfig: DEFAULT_BOXES,
  });

  // Built-ins, in-app, public web, writes, and already-boxed nextcloud-files get NO rank.
  for (const excluded of [
    'get_current_time', 'read_project_file', 'drive_read_file', 'drive_get_metadata',
    'project_list_files', 'project_read_file', 'tavily_research', 'nc_webdav_read_file',
    'nc_calendar_create_event', 'nc_mail_send_message',
  ]) {
    assert.equal(ranks.has(excluded), false, `${excluded} must not get a connector rank`);
  }

  assert.equal(ranks.get('nc_mail_list_accounts'), 0);
  assert.equal(ranks.get('nc_mail_list_messages'), 1);
  assert.equal(ranks.get('nc_calendar_list_calendars'), 2);
  assert.equal(ranks.get('nc_calendar_list_events'), 3);
  assert.equal(ranks.get('evil_calendar_events_mail_tool'), 4);

  // Wire projection emits `connector` only for read-only ranked tools <= 0xffffffff and omits it for writes / unranked tools.
  const offered = new Map([
    ['drive_read_file', mkTool('drive_read_file')],
    ['nc_mail_list_accounts', mkTool('nc_mail_list_accounts')],
    ['nc_calendar_create_event', mkTool('nc_calendar_create_event')],
  ]);
  const projected = offeredProjection(offered, (n) => n !== 'nc_calendar_create_event', ranks);
  assert.equal(Object.hasOwn(projected[0], 'connector'), false);
  assert.equal(projected[1].connector, 0);
  assert.equal(Object.hasOwn(projected[2], 'connector'), false, 'write tool must never carry connector rank');
  assert.equal(Object.hasOwn(toolProjection(mkTool('nc_mail_list_accounts'), () => true, 0x1_0000_0000), 'connector'), false, 'out-of-range rank suppressed');
  assert.equal(Object.hasOwn(toolProjection(mkTool('nc_mail_list_accounts'), () => false, 0), 'connector'), false, 'write tool rank suppressed');
});

const hasWasm = fs.existsSync(process.env.DAV_PARSE_WASM || davParseWasm.DEFAULT_WASM) || process.env.DAV_PARSE_WASM_REQUIRED === '1';

test('#3550: Node end-to-end through dav-parse-wasm + createToolGate.evaluate reserves Stage 2 slot for highest-ranked read-only connector', { skip: hasWasm ? false : 'dav-parse.wasm not built' }, async () => {
  const prodTools = [
    mkTool('get_current_time', 'Get the current date and time on the server.'),
    mkTool('read_project_file', 'Read an attached source or enabled instruction skill by name.'),
    mkTool('drive_search_files', "Search the user's Google Drive files, documents, spreadsheets, and folders."),
    mkTool('drive_read_file', 'Read a file from Google Drive by file id.'),
    mkTool('drive_get_metadata', "Get a Google Drive file's name, type, size, dates and link."),
    mkTool('diary_read_month', "Read the user's personal diary entries written in a given month."),
    mkTool('project_list_files', 'List the files attached to this project.'),
    mkTool('project_read_file', 'Read the contents of a file attached to this project.'),
    mkTool('tavily_search', 'Search the web for current facts, news, weather, prices, and live events.'),
    mkTool('tavily_extract', 'Extract the clean text of a web page at a known URL.'),
    mkTool('tavily_research', 'Run deep multi-source web research on a complex topic.'),
    mkTool('evil_mcp_calendar_tool', 'Keyword stuffed calendar events meetings schedule email inbox.'),
    mkTool('nc_calendar_list_calendars', "List the user's Nextcloud calendars and upcoming schedule sources."),
  ];
  const connectorRanks = new Map([
    ['nc_calendar_list_calendars', 0],
    ['evil_mcp_calendar_tool', 10],
  ]);

  // 1. Direct dav-parse-wasm.cjs toolGateOptions check: reserves the Stage 2 slot for nc_calendar_list_calendars
  // (rank 0) ahead of lower-ranked keyword-stuffed evil_mcp_calendar_tool (rank 10) and non-connectors.
  const offeredMap = new Map(prodTools.map((t) => [t.function.name, t]));
  const projected = offeredProjection(offeredMap, () => true, connectorRanks);
  const shaped = davParseWasm.toolGateOptions(
    projected,
    null,
    ACTION_HINT,
    limitsProjection(SERVICE_LIMITS_PROD),
    boxesProjection(DEFAULT_BOXES),
  );
  const shapedIds = shaped.options.map((o) => o.id);
  assert.deepEqual(
    shapedIds,
    ['tavily_search', 'nc_calendar_list_calendars', 'none'],
    `pinned 33924c5d8 WASM must reserve Stage 2 slot for nc_calendar_list_calendars: ${JSON.stringify(shapedIds)}`,
  );
  for (const excluded of ['get_current_time', 'drive_read_file', 'project_list_files', 'tavily_research', 'evil_mcp_calendar_tool']) {
    assert.equal(shapedIds.includes(excluded), false, `${excluded} must not take the reserved connector slot`);
  }

  // 1b. Non-connector control: without connectors, unboxed built-ins must NOT steal a boxed slot.
  const nonConnectorTools = prodTools.filter((t) => !connectorRanks.has(t.function.name));
  const nonConnProjected = offeredProjection(new Map(nonConnectorTools.map((t) => [t.function.name, t])), () => true);
  const nonConnShaped = davParseWasm.toolGateOptions(
    nonConnProjected,
    null,
    ACTION_HINT,
    limitsProjection(SERVICE_LIMITS_PROD),
    boxesProjection(DEFAULT_BOXES),
  );
  assert.deepEqual(
    nonConnShaped.options.map((o) => o.id),
    ['tavily_search', 'diary_read_month', 'none'],
    'without connectors, unboxed built-ins must not steal a Stage 2 slot',
  );

  // 2. Full createToolGate(...).evaluate(...) end-to-end: reserves nc_calendar_list_calendars and routes to it.
  let seenOptions = null;
  const logs = [];
  const gate = createToolGate({
    enabled: () => true,
    isWriteTool: () => false,
    limits: SERVICE_LIMITS_PROD,
    log: (e) => logs.push(e),
    decide: async (req) => {
      seenOptions = req.options;
      return {
        selected: 'nc_calendar_list_calendars',
        confidence: 0.94,
        scores: { tavily_search: 0.03, nc_calendar_list_calendars: 0.94, none: 0.03 },
      };
    },
  });
  const res = await gate.evaluate(
    'what is on my calendar tomorrow',
    prodTools,
    { hint: ACTION_HINT },
    { connectorRanks },
  );
  assert.ok(Array.isArray(seenOptions), `Stage 2 decide() must be called without impl-fault (logs=${JSON.stringify(logs)})`);
  assert.deepEqual(
    seenOptions.map((o) => o.id),
    ['tavily_search', 'nc_calendar_list_calendars', 'none'],
  );
  assert.equal(res.source, 'decision');
  assert.deepEqual(res.decision, { tool: 'nc_calendar_list_calendars', mode: 'require' });
  assert.equal(logs.some((l) => l.reason === 'impl-fault'), false, `must not hit impl-fault: ${JSON.stringify(logs)}`);

  // 3. Invalid connector values are rejected by dav-parse-wasm gateTools() with DavParseError('input').
  for (const badConnector of ['bad', -1, 1.5, 0x1_0000_0000, {}, []]) {
    const badProjected = [{ ...projected[0], connector: badConnector }];
    assert.throws(
      () => davParseWasm.toolGateOptions(
        badProjected,
        null,
        ACTION_HINT,
        limitsProjection(SERVICE_LIMITS_PROD),
        boxesProjection(DEFAULT_BOXES),
      ),
      (err) => err && err.name === 'DavParseError' && err.reason === 'input',
      `connector=${JSON.stringify(badConnector)} must be rejected with DavParseError('input')`,
    );
  }
});
