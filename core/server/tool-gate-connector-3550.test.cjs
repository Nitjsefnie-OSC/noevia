'use strict';
// #3550: connector provenance & deterministic enable-order ranks (Node/Rust parity).
const test = require('node:test');
const assert = require('node:assert/strict');
const { toolProjection, offeredProjection, isUserConnectorBox, connectorRanksFor, DEFAULT_BOXES } = require('./tool-gate.cjs');
const { isPersonalBox } = require('./tools-mode.cjs');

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

  // Wire projection emits `connector` only for ranked tools and omits it for unranked tools.
  const offered = new Map([
    ['drive_read_file', mkTool('drive_read_file')],
    ['nc_mail_list_accounts', mkTool('nc_mail_list_accounts')],
  ]);
  const projected = offeredProjection(offered, () => true, ranks);
  assert.equal(Object.hasOwn(projected[0], 'connector'), false);
  assert.equal(projected[1].connector, 0);
  assert.equal(Object.hasOwn(toolProjection(mkTool('drive_read_file'), () => true), 'connector'), false);
});
