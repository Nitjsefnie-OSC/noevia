'use strict';
// sbstndalton/noevia#2399: (the classic sidebar wiring went with the classic UI) the v2 rail says so when a search query is over the server's 200-character limit, and when the
// server cut the message-text matches short (truncated). Browser proof: qa/search-limits-2399.cjs.
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');

const read = (f) => fs.readFileSync(path.join(__dirname, '../..', f), 'utf8');

test('noevia#2399 the client limit is the one the server enforces', () => {
  const core = path.join(__dirname, '../../../noevia-core/server/routes/chat-lists.cjs');
  assert.match(read('src/shared/sidebar-search.ts'), /export const SEARCH_MAX_QUERY = 200;/);
  if (fs.existsSync(core)) assert.match(fs.readFileSync(core, 'utf8'), /SEARCH_MAX_QUERY = 200/, 'noevia-core still caps a query at 200');
});
