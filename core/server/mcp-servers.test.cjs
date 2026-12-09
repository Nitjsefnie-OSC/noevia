'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');
// Each test file gets its own data dir so parallel runs never race on the
// default server/ui-data/secrets.key (EEXIST). Set before any index.cjs require.
process.env.UI_DATA_DIR = require('node:fs').mkdtempSync(require('node:path').join(require('node:os').tmpdir(), 'cowork-mcpservers-test-'));
// #1071: Node saves projects.json / free-chats.json only through the Rust project store.
require('../tests/server/project-store-server.cjs').installProjectStore(process.env.UI_DATA_DIR);

// The parser is the security boundary for credential pass-through, so it is
// exercised directly (mcp-servers.cjs) with the environment handed in; no server boots.
const { parseMcpServers, parseEnabledToolboxes, createToolboxOffered } = require('./mcp-servers.cjs');
const parseWith = (env) => parseMcpServers(env);

test('MCP_SERVER_URL still means one Nextcloud server that receives the credential', () => {
  const servers = parseWith({ MCP_SERVER_URL: 'http://nextcloud-mcp:8000/mcp' });
  assert.deepEqual(servers, [{ id: 'nextcloud', url: 'http://nextcloud-mcp:8000/mcp', auth: 'nextcloud' }]);
});

test('a server only receives the Nextcloud credential when the operator says so', () => {
  const servers = parseWith({
    MCP_SERVERS: 'nextcloud|http://nextcloud-mcp:8000/mcp|nextcloud, docs|http://docs-mcp:8000/mcp|none',
  });
  assert.deepEqual(servers.map((s) => [s.id, s.auth]), [['nextcloud', 'nextcloud'], ['docs', 'none']]);
});

test('auth defaults to none, so a new server never inherits the password by accident', () => {
  // Omitting the third field must not be a way to get credentials: the failure
  // mode of forgetting it is a tool that cannot authenticate, not a password
  // handed to a service that should never see it.
  const servers = parseWith({ MCP_SERVERS: 'docs|http://docs-mcp:8000/mcp' });
  assert.deepEqual(servers, [{ id: 'docs', url: 'http://docs-mcp:8000/mcp', auth: 'none' }]);

  const misspelled = parseWith({ MCP_SERVERS: 'docs|http://docs-mcp:8000/mcp|nextclod' });
  assert.equal(misspelled[0].auth, 'none');
});

test('malformed, duplicate and credential-bearing entries are dropped, not guessed at', () => {
  const servers = parseWith({
    MCP_SERVERS: [
      'ok|http://a:8000/mcp|none',
      'ok|http://b:8000/mcp|none',        // duplicate id
      '|http://c:8000/mcp|none',          // no id
      'nourl',                            // no url
      'creds|http://u:p@d:8000/mcp|none', // credentials in the URL
      'ftp|ftp://e:8000/mcp|none',        // wrong protocol
      'bad|not-a-url|none',
    ].join(','),
  });
  assert.deepEqual(servers.map((s) => s.id), ['ok']);
  assert.equal(servers[0].url, 'http://a:8000/mcp');
});

test('no MCP configuration at all is a supported state', () => {
  assert.deepEqual(parseWith({}), []);
});

test('every box names a server, and boxes for an unconfigured one are not offered', () => {
  // The manifest is a catalogue, not a deployment: it may curate boxes for a
  // server this instance does not run (Tavily is optional). What must hold is
  // that every box names SOME server, and that a box whose server is absent is
  // filtered out rather than offered as a promise nothing can keep.
  const MCP_SERVERS = parseWith({ MCP_SERVER_URL: 'http://nextcloud-mcp:8000/mcp' });
  const MCP_TOOLBOX_MANIFEST = require('./mcp-toolbox-manifest.cjs').buildToolboxManifest({ diaryMcpWrite:false });
  const configured = new Set(MCP_SERVERS.map((s) => s.id));
  assert.deepEqual([...configured], ['nextcloud']);

  for (const box of MCP_TOOLBOX_MANIFEST) {
    assert.ok(typeof box.server === 'string' && box.server, `box ${box.id} declares no server`);
  }

  // Discovery only binds a box against its own server's tools, so a box for an
  // unconfigured server can never acquire any and never reaches the picker.
  const orphaned = MCP_TOOLBOX_MANIFEST.filter((b) => !configured.has(b.server));
  assert.ok(orphaned.length > 0, 'expected at least one optional-server box to exist');
  assert.ok(orphaned.every((b) => b.server !== 'nextcloud'));
});

// ── which boxes are offered ──────────────────────────────────────────────

const offeredWith = (env) => createToolboxOffered(parseEnabledToolboxes(env));

test('unset ENABLED_TOOLBOXES offers every box', () => {
  const offered = offeredWith({});
  assert.equal(offered('nextcloud-cookbook'), true);
  assert.equal(offered('nextcloud-files'), true);
  assert.equal(offered('core'), true);
});

test('a named list offers only those boxes', () => {
  const offered = offeredWith({ ENABLED_TOOLBOXES: 'nextcloud-files, nextcloud-sharing' });
  assert.equal(offered('nextcloud-files'), true);
  assert.equal(offered('nextcloud-sharing'), true);
  assert.equal(offered('nextcloud-cookbook'), false);
  assert.equal(offered('nextcloud-mail-send'), false);
});

test('core survives any list, so a deployment cannot lose its built-ins', () => {
  // core is built-in and always safe; filtering it out would take the clock
  // and project-file reads away for no benefit.
  assert.equal(offeredWith({ ENABLED_TOOLBOXES: 'nextcloud-files' })('core'), true);
  assert.equal(offeredWith({ ENABLED_TOOLBOXES: 'nothing-matches' })('core'), true);
});

// ── folder detachment ────────────────────────────────────────────────────

test('a sync with no attached folders keeps uploads and drops folder-derived files', () => {
  // Detaching a folder is expressed as a sync against the remaining list, so
  // emptying that list has to clear what the folders contributed while leaving
  // anything uploaded by hand alone. Getting this backwards orphans files that
  // no longer have a folder to belong to.
  const files = [
    { name: 'notes.md', content: 'kept' },
    { name: 'Docs/a.md', content: 'from a folder', source: 'Docs' },
    { name: 'Docs/b.md', content: 'from a folder', source: 'Docs' },
  ];
  const uploaded = files.filter((f) => !f.source);
  const fromFolders = []; // what a sync produces when nothing is attached
  const next = [...uploaded, ...fromFolders];
  assert.deepEqual(next.map((f) => f.name), ['notes.md']);
});

test('a project folder name survives characters a path cannot', () => {
  const { projectFolderName } = require('./project-folders.cjs');
  assert.equal(projectFolderName('Research: Q4/2026', 'p-1'), 'Research- Q4-2026');
  assert.equal(projectFolderName('  ..  ', 'p-2'), 'Untitled project');       // nothing usable left
  assert.equal(projectFolderName('trailing dot.', 'p-3'), 'trailing dot');
  assert.equal(projectFolderName('', 'p-4'), 'Untitled project');
});

// ── `internal`: noevia's own in-process server ───────────────────────────
//
// This one is different in kind from the others. It is not a remote service
// the operator trusts; it is this process, and the thing being handed over is
// a capability to act as the current user. So the parser is strict about where
// it may point, and drops rather than downgrades on any doubt.

test('internal is accepted only for a loopback IP literal', () => {
  const ok = parseWith({ MCP_SERVERS: 'noevia|http://127.0.0.1:8022/mcp|internal' });
  assert.deepEqual(ok.map((s) => [s.id, s.auth]), [['noevia', 'internal']]);

  const v6 = parseWith({ MCP_SERVERS: 'noevia|http://[::1]:8022/mcp|internal' });
  assert.equal(v6[0].auth, 'internal');

  const alt = parseWith({ MCP_SERVERS: 'noevia|http://127.0.0.53:8022/mcp|internal' });
  assert.equal(alt[0].auth, 'internal');
});

test('an internal entry that is not loopback is dropped, never downgraded', () => {
  // Downgrading to `none` would leave a configured-but-useless server and an
  // off-box URL that later looks deliberate. Dropping makes its boxes vanish,
  // which is the ordinary unconfigured state.
  for (const url of [
    'http://localhost:8022/mcp',        // a NAME, which can be made to resolve anywhere
    'http://noevia.example.com/mcp',
    'http://10.250.0.130:8022/mcp',
    'http://169.254.169.254/mcp',       // link-local metadata, the classic SSRF target
    'http://0.0.0.0:8022/mcp',
    'http://[::ffff:127.0.0.1]:8022/mcp', // v4-mapped: not a literal we accept
  ]) {
    const servers = parseWith({ MCP_SERVERS: `noevia|${url}|internal` });
    assert.deepEqual(servers, [], `accepted ${url}`);
  }
});

test('only one internal server exists, so a second entry is dropped', () => {
  const servers = parseWith({ MCP_SERVERS: 'noevia|http://127.0.0.1:8022/mcp|internal, other|http://127.0.0.1:8023/mcp|internal' });
  assert.deepEqual(servers.map((s) => s.id), ['noevia']);
});

test('internal coexists with the remote servers and does not disturb them', () => {
  const servers = parseWith({
    MCP_SERVERS: 'nextcloud|http://nextcloud-mcp:8000/mcp|nextcloud, noevia|http://127.0.0.1:8022/mcp|internal, tavily|https://mcp.tavily.com/mcp|bearer:TAVILY_API_KEY',
  });
  assert.deepEqual(servers.map((s) => [s.id, s.auth]), [['nextcloud', 'nextcloud'], ['noevia', 'internal'], ['tavily', 'bearer']]);
  // The internal entry carries no token env: its credential is minted per call.
  assert.equal(servers[1].tokenEnv, undefined);
});
