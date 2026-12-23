const srcPath = require('./src-path.cjs');
// #1511: "Move to <project>" and "Remove from project" in the chat menu, through the one move path
// (POST /api/chats/:id/move, moveChatToProject). The pure target rule mirrors the server's (#810):
// a project takes chats when it is not archived and has Chat mode. The menu and the App handler are
// checked by source contract, because the menu opens only on a click (the click path is a browser
// check, left unverified here).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const SRC = path.join(__dirname, '../../src');
const read = (f) => fs.readFileSync(srcPath(f), 'utf8');

async function loadMove() {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({ configFile: false, root: path.resolve(__dirname, '../..'), server: { middlewareMode: true }, appType: 'custom' });
  try {
    return await server.ssrLoadModule('/src/shared/chat-move.ts');
  } finally {
    await server.close();
  }
}

const project = (id, extra = {}) => ({ id, name: id, goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 0, updatedAt: 0, ...extra });

test('a chat can move into any live project, whatever its stored modes, and not into its own (#1576)', async () => {
  const { chatMoveTargets } = await loadMove();
  const projects = [project('a'), project('b', { modes: ['chat', 'code'] }), project('c', { archived: true }), project('d', { modes: ['cowork'] }), project('e', { modes: [] })];
  // a is the chat’s own project and c is archived; d (once Task-only) and e (empty modes) are chat projects since #1576.
  assert.deepEqual(chatMoveTargets(projects, { projectId: 'a' }).map(p => p.id), ['b', 'd', 'e']);
});

test('a project without a modes list counts as Chat, as the server reads it', async () => {
  const { chatMoveTargets } = await loadMove();
  assert.deepEqual(chatMoveTargets([project('old')], { projectId: null }).map(p => p.id), ['old']);
});

test('a free chat is offered every live Chat project, and nothing is offered when there are none', async () => {
  const { chatMoveTargets } = await loadMove();
  const projects = [project('x'), project('y', { archived: true })];
  assert.deepEqual(chatMoveTargets(projects, { projectId: null }).map(p => p.id), ['x']);
  assert.deepEqual(chatMoveTargets([], { projectId: null }), []);
});
