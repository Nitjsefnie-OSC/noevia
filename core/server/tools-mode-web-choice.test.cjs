'use strict';
// L38 F8: the web choice on a Node turn, checked against the table the Rust front checks too
// (rs/crates/chat-prepare/tests/fixtures/web-choice.v1.json, web_need.rs `the_shared_web_choice_table_holds`).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const { webChoice, webOpenOnNode, mentionsBox, WEB_EGRESS_BOXES } = require('./tools-mode.cjs');

const TABLE = JSON.parse(fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'crates', 'chat-prepare', 'tests', 'fixtures', 'web-choice.v1.json'), 'utf8'));

test('every row of the shared table: the same choice and the same open/closed answer as the Rust front', () => {
  assert.ok(TABLE.cases.length >= 19);
  for (const c of TABLE.cases) {
    const choice = webChoice({ webMode: c.webMode ?? undefined, webChip: c.webChip ?? undefined, userOff: c.userOff });
    assert.equal(choice, c.choice, c.name);
    assert.equal(webOpenOnNode(choice, c.message, c.earlier ?? [], c.diary), c.open, c.name);
  }
});

test('the web egress boxes are the two the Rust front names, and an @ mention is read as the web client reads it', () => {
  const src = fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'crates', 'chat-prepare', 'src', 'tools_mode.rs'), 'utf8');
  const m = /pub const WEB_EGRESS_BOXES: \[&str; (\d+)\] = \[([^\]]*)\]/.exec(src);
  assert.ok(m, 'WEB_EGRESS_BOXES not found');
  const rust = m[2].split(',').map((x) => x.trim()).map((x) => (x === 'WEB_SEARCH_BOX' ? 'web-search' : x.replace(/"/g, ''))).filter(Boolean);
  assert.deepEqual([...rust].sort(), [...WEB_EGRESS_BOXES].sort());
  assert.equal(mentionsBox('use @web-crawl on it', 'web-crawl'), true);
  assert.equal(mentionsBox('mail me@web-crawl.test', 'web-crawl'), false);
  assert.equal(mentionsBox('no mention', 'web-crawl'), false);
});
