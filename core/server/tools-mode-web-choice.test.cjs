'use strict';
// L38 F8: the web choice on a Node turn, checked against the table the Rust front checks too
// (rs/crates/chat-prepare/tests/fixtures/web-choice.v1.json, web_need.rs `the_shared_web_choice_table_holds`).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const tm = require('./tools-mode.cjs');
const { webChoice, relayedWebChoice, webBoxAllowed, webOpenOnNode, mentionsBox, WEB_EGRESS_BOXES } = tm;

const TABLE = JSON.parse(fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'crates', 'chat-prepare', 'tests', 'fixtures', 'web-choice.v1.json'), 'utf8'));

test('every row of the shared table: the same choice and the same open/closed answer as the Rust front', () => {
  assert.ok(TABLE.cases.length >= 40);
  const kindOf = (name) => TABLE.toolKinds[name] ?? 'private';
  for (const c of TABLE.cases) {
    const choice = webChoice({ webMode: c.webMode ?? undefined, webChip: c.webChip ?? undefined, userOff: c.userOff });
    assert.equal(choice, c.choice, c.name);
    const relayed = relayedWebChoice({ webMode: c.webMode ?? undefined, webChip: c.webChip ?? undefined, userOff: c.userOff,
      pickedWeb: Array.isArray(c.turnToolboxes) && c.turnToolboxes.includes('web-search') });
    assert.equal(relayed, c.relayed ?? c.choice, `${c.name}: relayed`);
    assert.equal(webOpenOnNode(relayed, c.message, c.earlier ?? [], c.diary, kindOf), c.open, c.name);
  }
});

// T2 N3: the saved opt-out holds against everything but a turn's own On for Web search (the offer's rule).
test('the box rows of the shared table: a turn On beats a saved web-search opt-out only', () => {
  assert.ok(TABLE.boxes.length >= 5);
  for (const r of TABLE.boxes) assert.equal(webBoxAllowed(r.relayed, r.box, r.savedOff), r.allowed, r.name);
});

// T2 N1: a legacy `webChip:false` with no webMode stays Off on a relayed turn, as on main.
test('an older client\'s chip OFF is Off on a relayed turn, and webMode auto still wins over it', () => {
  assert.equal(relayedWebChoice({ webChip: false }), 'off');
  assert.equal(relayedWebChoice({ webMode: 'bogus', webChip: false }), 'off');
  assert.equal(relayedWebChoice({ webMode: 'auto', webChip: false }), 'auto');
  assert.equal(relayedWebChoice({ webMode: 'auto', webChip: false, pickedWeb: true }), 'on');
  assert.equal(relayedWebChoice({ webChip: false, pickedWeb: true }), 'off');
  assert.equal(relayedWebChoice({ webMode: 'on', webChip: false }), 'on');
  assert.equal(relayedWebChoice({ pickedWeb: true, userOff: true }), 'off');
  assert.equal(relayedWebChoice({ pickedWeb: true }), 'on');
});

test('the web egress boxes are the two the Rust front names, and an @ mention is read as the web client reads it', () => {
  const src = fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'crates', 'chat-prepare', 'src', 'tools_mode.rs'), 'utf8');
  const m = /pub const WEB_EGRESS_BOXES: \[&str; (\d+)\] = \[([^\]]*)\]/.exec(src);
  assert.ok(m, 'WEB_EGRESS_BOXES not found');
  const rust = m[2].split(',').map((x) => x.trim()).map((x) => (x === 'WEB_SEARCH_BOX' ? 'web-search' : x.replace(/"/g, ''))).filter(Boolean);
  assert.equal(rust.length, Number(m[1]), 'parsed every WEB_EGRESS_BOXES entry');
  assert.deepEqual([...rust].sort(), [...WEB_EGRESS_BOXES].sort());
  assert.equal(mentionsBox('use @web-crawl on it', 'web-crawl'), true);
  assert.equal(mentionsBox('mail me@web-crawl.test', 'web-crawl'), false);
  assert.equal(mentionsBox('no mention', 'web-crawl'), false);
  // T2 L2: a tool of the box named with `@` counts, as the Rust front's `mentioned` reads it.
  assert.equal(mentionsBox('use @tavily_search please', 'web-search', ['tavily_search']), true);
  assert.equal(mentionsBox('use @tavily_search please', 'web-search'), false);
});

// T2 M3: the Diary patterns and the creative-request rule are the Rust front's, character for character, so a message
// names the Diary on a Node turn exactly as it does on a Rust one (the table above holds rows that told them apart).
test('the Diary patterns and the creative-request rule equal the Rust ones', () => {
  const rust = fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'crates', 'chat-prepare', 'src', 'tools_mode.rs'), 'utf8');
  const intent = fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'crates', 'tool-gate', 'src', 'intent.rs'), 'utf8');
  const raw = (name) => { const m = new RegExp(`const ${name}: &str = r"(.*)";`).exec(rust); assert.ok(m, `${name} not found`); return m[1]; };
  assert.equal(tm.DIARY_RE.source, raw('DIARY'));
  assert.equal(tm.DIARY_MINE_RE.source, raw('DIARY_MINE'));
  assert.equal(tm.DIARY_RE.flags, 'i');
  assert.equal(tm.DIARY_MINE_RE.flags, 'i');
  const verbs = /const VERBS: \[&str; (\d+)\] = \[([^\]]*)\];/.exec(intent);
  assert.ok(verbs, 'VERBS not found');
  const parsed = [...verbs[2].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
  assert.equal(parsed.length, Number(verbs[1]), 'parsed every VERBS entry');
  assert.deepEqual(tm.CREATIVE_VERBS, parsed);
  const pieces = /const PIECES: &str = "([^"]*)";/.exec(intent)[1].replace(/\\\r?\n\s*/g, '').split(/\s+/).filter(Boolean);
  assert.deepEqual([...tm.CREATIVE_PIECES].sort(), [...new Set(pieces)].sort());
  assert.equal(tm.CREATIVE_WINDOW, Number(/const WINDOW: usize = (\d+);/.exec(intent)[1]));
  // And the cases the older Node pattern got wrong.
  assert.deepEqual(tm.automaticBoxesFor('what did I write yesterday about the weather?'), ['diary']);
  assert.deepEqual(tm.automaticBoxesFor('what is the latest price of dairy milk?'), ['web-search']);
  assert.deepEqual(tm.automaticBoxesFor('write a short story about the latest news (Diary)'), ['web-search']);
  assert.deepEqual(tm.automaticBoxesFor('write a story about the latest news in my diary'), ['diary']);
});
