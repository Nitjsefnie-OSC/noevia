'use strict';
// noevia#3601: Diary "today" (diary_read_today and diary_append) uses the person's turn time zone
// carried inside the HMAC-signed internal MCP capability token, falling back to the server zone
// only when no turn time zone was provided.
const test = require('node:test');
const assert = require('node:assert/strict');
const { AsyncLocalStorage } = require('node:async_hooks');
const { mintToken, verifyToken, createHandler } = require('./mcp-internal.cjs');
const { createInternalTools } = require('./mcp-internal-tools.cjs');

const KEY = Buffer.from('synthetic-test-key-3601');

test('mcp-internal token carries optional tz under HMAC and passes ctx.timeZone to handlers (#3601)', async () => {
  const plain = mintToken(KEY, { uid: 'u1', w: 0, now: 1000 });
  const vPlain = verifyToken(KEY, plain, 1500);
  assert.equal(vPlain.ok, true);
  assert.equal(vPlain.claims.tz, undefined);

  const withTz = mintToken(KEY, { uid: 'u1', w: 1, tz: 'UTC', now: 1000 });
  const vTz = verifyToken(KEY, withTz, 1500);
  assert.equal(vTz.ok, true);
  assert.equal(vTz.claims.tz, 'UTC');

  const diaryCalls = [];
  const appendCalls = [];
  const definitions = createInternalTools({
    diary: async (endpoint) => {
      diaryCalls.push(endpoint);
      return { day: '2026-12-08', today_log: 'Synthetic note', standing: '' };
    },
    diaryAppend: async (args) => {
      appendCalls.push(args);
      return { queued: false, day: '2026-12-08', xid: 'x1' };
    },
  });
  const handle = createHandler({ key: KEY, definitions, now: () => 1500 });

  // 1. With turn timezone UTC: diary_read_today queries /day?tz=UTC.
  const r1 = await handle({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'diary_read_today', arguments: {} } },
    mintToken(KEY, { uid: 'u1', w: 0, tz: 'UTC', now: 1000 }));
  assert.equal(r1.status, 200);
  assert.match(r1.body.result.content[0].text, /2026-12-08/);
  assert.deepEqual(diaryCalls, ['/day?tz=UTC']);

  // 2. Without turn timezone: falls back to /day (server clock).
  const r2 = await handle({ jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'diary_read_today', arguments: {} } },
    mintToken(KEY, { uid: 'u1', w: 0, now: 1000 }));
  assert.equal(r2.status, 200);
  assert.deepEqual(diaryCalls, ['/day?tz=UTC', '/day']);

  // 3. diary_append inherits ctx.timeZone when args.timezone is omitted, and preserves explicit args.timezone.
  const r3 = await handle({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'diary_append', arguments: { text: 'Quiet walk' } } },
    mintToken(KEY, { uid: 'u1', w: 1, tz: 'America/New_York', now: 1000 }));
  assert.equal(r3.status, 200);
  const r4 = await handle({ jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'diary_append', arguments: { text: 'Another', timezone: 'Asia/Tokyo' } } },
    mintToken(KEY, { uid: 'u1', w: 1, tz: 'America/New_York', now: 1000 }));
  assert.equal(r4.status, 200);
  assert.deepEqual(appendCalls, [
    { text: 'Quiet walk', title: undefined, timezone: 'America/New_York' },
    { text: 'Another', title: undefined, timezone: 'Asia/Tokyo' },
  ]);
});

test('mcp-wiring mcpInternalAuth encodes internalCallTimeZone from AsyncLocalStorage scope (#3601)', async () => {
  const { createMcpWiring } = require('./mcp-wiring.cjs');
  const scope = new AsyncLocalStorage();
  const wiring = createMcpWiring({
    servers: [],
    mcp: {},
    discovery: { discover: async () => ({}) },
    directoryMcp: { asServers: () => [], boxFor: () => null, headersFor: () => ({}), signal: () => null },
    mcpOAuth: { connected: async () => false },
    directoryUrlAllowed: async () => false,
    credentialOriginAllowed: () => false,
    scope,
    storageFor: () => null,
    isWriteTool: () => false,
    internal: { mintToken },
    internalKey: KEY,
    reduceToolResult: (text) => ({ text, reduced: false }),
  });

  const authHeader = scope.run(
    { workspace: { userId: 'u-tz' }, internalCallProject: null, internalCallTimeZone: 'Europe/Berlin' },
    () => wiring.mcpInternalAuth('diary_read_today'),
  );
  const token = authHeader.Authorization.replace(/^Bearer /, '');
  const verified = verifyToken(KEY, token);
  assert.equal(verified.ok, true);
  assert.equal(verified.claims.tz, 'Europe/Berlin');
});
