// noevia#2853/#2854: the in-app project tools' clip behind NOEVIA_INAPP_CLIP_SAFE=1 (off by default).
// The Rust front's crates/server-projects (file_read.rs clip_with, inapp_search.rs finish_with) reads
// the same switch; its unit tests pin the same answers.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createInternalTools } = require('./mcp-internal-tools.cjs');

const CTX = { userId: 'qa-user', projectId: 'qa-proj' };
const MARK = '\n…[truncated]';

function tools({ files = [{ name: 'QA.md', content: 'x' }], search = async () => [], rag = true } = {}) {
  const project = { id: 'qa-proj', files };
  const calls = [];
  const t = createInternalTools({
    cap: 8000,
    getProject: (id) => (id === project.id ? project : null),
    diary: async () => ({}),
    readProjectFile: async () => '',
    ragAvailable: () => rag,
    search: async (...args) => { calls.push(args); return search(...args); },
  });
  return { t, calls };
}

function withSwitch(value, fn) {
  return async () => {
    const before = process.env.NOEVIA_INAPP_CLIP_SAFE;
    if (value == null) delete process.env.NOEVIA_INAPP_CLIP_SAFE; else process.env.NOEVIA_INAPP_CLIP_SAFE = value;
    try { await fn(); } finally {
      if (before == null) delete process.env.NOEVIA_INAPP_CLIP_SAFE; else process.env.NOEVIA_INAPP_CLIP_SAFE = before;
    }
  };
}

// "[from QA.md] " is 13 units; the emoji then starts at unit 7 999, so unit 8 000 cuts it in half.
const HALVED = `${'a'.repeat(8000 - 13 - 1)}\u{1F600}b`;

for (const off of [undefined, '0', 'true', ' 1']) {
  test(`switch ${JSON.stringify(off)}: today's answers, unchanged`, withSwitch(off, async () => {
    const { t } = tools({ search: async () => [{ file: 'QA.md', body: HALVED }] });
    const out = await t.project_search.handler({ query: 'qa' }, CTX);
    assert.equal(out.length, 8000 + MARK.length);
    assert.equal(out.charCodeAt(7999), 0xd83d, 'the lone high surrogate of today');
    const long = 'q'.repeat(9000);
    const none = await tools().t.project_search.handler({ query: long }, CTX);
    assert.equal(none, `Nothing in this project matched "${long}".`, 'unclipped today (#2853)');
    // Today the search runs before the file list is read: a malformed list throws after it.
    const bad = tools({ files: 'QA.md' });
    await assert.rejects(() => bad.t.project_search.handler({ query: 'qa' }, CTX), TypeError);
    assert.equal(bad.calls.length, 1);
  }));
}

test('switch 1: the cut never halves a surrogate pair', withSwitch('1', async () => {
  const { t } = tools({ search: async () => [{ file: 'QA.md', body: HALVED }] });
  const out = await t.project_search.handler({ query: 'qa' }, CTX);
  assert.equal(out, `[from QA.md] ${'a'.repeat(8000 - 13 - 1)}${MARK}`);
  assert.ok(out.isWellFormed());
  // A pair that ends exactly at the cap stays whole; an exact fit is not marked.
  const whole = `${'a'.repeat(8000 - 13 - 2)}\u{1F600}`;
  const fit = await tools({ search: async () => [{ file: 'QA.md', body: whole }] }).t.project_search.handler({ query: 'qa' }, CTX);
  assert.equal(fit, `[from QA.md] ${whole}`);
  const over = await tools({ search: async () => [{ file: 'QA.md', body: `${whole}c` }] }).t.project_search.handler({ query: 'qa' }, CTX);
  assert.equal(over, `[from QA.md] ${whole}${MARK}`);
}));

test('switch 1: the no-match answer is clipped like every other answer (#2853)', withSwitch('1', async () => {
  const short = await tools().t.project_search.handler({ query: 'qa "x"' }, CTX);
  assert.equal(short, 'Nothing in this project matched "qa "x"".');
  const long = 'q'.repeat(9000);
  const none = await tools().t.project_search.handler({ query: long }, CTX);
  const full = `Nothing in this project matched "${long}".`;
  assert.equal(none, `${full.slice(0, 8000)}${MARK}`);
}));

test('switch 1: a malformed file list throws before the search (#2853)', withSwitch('1', async () => {
  for (const files of ['QA.md', { a: 1 }, [null]]) {
    const bad = tools({ files });
    await assert.rejects(() => bad.t.project_search.handler({ query: 'qa' }, CTX), TypeError);
    assert.equal(bad.calls.length, 0, JSON.stringify(files));
  }
  // A falsy list is still an empty one: the search runs and nothing is usable.
  const empty = tools({ files: null, search: async () => [{ file: 'QA.md', body: 'x' }] });
  assert.equal(await empty.t.project_search.handler({ query: 'qa' }, CTX), 'Nothing in this project matched "qa".');
  assert.equal(empty.calls.length, 1);
}));

test('switch 1: the file list is cut the same way', withSwitch('1', async () => {
  // "Pass a name ...\n" + one line per file; pad a name so unit 8 000 lands inside an emoji.
  const head = 'Pass a name exactly as shown (or just its file name, when unique) to project_read_file.\n';
  const tail = ' — text, 1 chars';
  const name = `${'n'.repeat(8000 - head.length - 1)}\u{1F600}`;
  const { t } = tools({ files: [{ name, content: 'x' }] });
  const out = await t.project_list_files.handler({}, CTX);
  assert.equal(out, `${head}${'n'.repeat(8000 - head.length - 1)}${MARK}`);
  assert.ok(!`${head}${name}${tail}`.slice(0, 8000).isWellFormed(), 'today would halve it');
}));

test('switch 1: word-for-word excerpts without retrieval are cut the same way', withSwitch('1', async () => {
  // The excerpt holds the whole query, so a long query carries it over the cap: unit 8 000 lands inside the emoji.
  const query = HALVED;
  const { t, calls } = tools({ files: [{ name: 'QA.md', content: query }], rag: false });
  const out = await t.project_search.handler({ query }, CTX);
  assert.equal(calls.length, 0, 'nothing is searched');
  assert.equal(out, `[from QA.md] ${'a'.repeat(8000 - 13 - 1)}${MARK}`);
}));
