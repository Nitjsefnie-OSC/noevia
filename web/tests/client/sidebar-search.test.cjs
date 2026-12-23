// #439: pure helpers behind the sidebar search box's keyboard navigation and match
// highlighting. No jsdom is installed in this repo, so `sidebar-search.ts` is transpiled and
// run directly (the same technique tests/client/menu-nav.test.cjs already uses) rather than mounting
// a real DOM/React tree.
'use strict';
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path'), ts = require('typescript');

const code = ts.transpileModule(
  fs.readFileSync(path.join(__dirname, '../../src/shared/sidebar-search.ts'), 'utf8'),
  { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } },
).outputText;
// Run in *this* realm (not vm.runInNewContext's separate one) so the plain objects/arrays this
// module builds share this file's Object/Array prototypes — deepEqual below treats a
// same-shape object from a different vm context as unequal (different constructors).
const exports_ = {};
new Function('exports', 'require', code)(exports_, (m) => { throw new Error('unexpected import ' + m); });
const { escapeRegExp, highlightSegments, buildSearchResults, matchingDestinations, searchResultKey, matchingProjectFiles, FILE_RESULTS_MAX, parseProjectFileTextSearch, mergeProjectFileHits, createProjectFileTextSearch } = exports_;

test('escapeRegExp neutralises every regex metacharacter', () => {
  assert.equal(escapeRegExp('a.b('), 'a\\.b\\(');
  assert.equal(escapeRegExp('[test]+*?^${}|\\'), '\\[test\\]\\+\\*\\?\\^\\$\\{\\}\\|\\\\');
  // A regex built from the escaped text must match only the literal string, and must not throw.
  assert.doesNotThrow(() => new RegExp(escapeRegExp('a.b('), 'ig'));
  assert.deepEqual('a.b(c'.match(new RegExp(escapeRegExp('a.b('), 'ig')), ['a.b(']);
});

test('highlightSegments returns the whole text unmatched for an empty query', () => {
  assert.deepEqual(highlightSegments('Synthetic audit', ''), [{ key: 0, text: 'Synthetic audit', match: false }]);
  assert.deepEqual(highlightSegments('Synthetic audit', '   '), [{ key: 0, text: 'Synthetic audit', match: false }]);
});

test('highlightSegments matches case-insensitively and splits around every occurrence', () => {
  const segs = highlightSegments('Audit the Q3 audit report', 'audit');
  assert.deepEqual(segs.map((s) => [s.text, s.match]), [
    ['Audit', true],
    [' the Q3 ', false],
    ['audit', true],
    [' report', false],
  ]);
});

test('highlightSegments never throws on regex-special punctuation, and matches it literally', () => {
  assert.doesNotThrow(() => highlightSegments('a.b(c) and a.b(c) again', 'a.b('));
  const segs = highlightSegments('a.b(c) and a.b(c) again', 'a.b(');
  assert.deepEqual(segs.filter((s) => s.match).map((s) => s.text), ['a.b(', 'a.b(']);
  // A literal "." must not have matched an unrelated character the way an unescaped regex would.
  assert.doesNotThrow(() => highlightSegments('axbc', '.'));
  assert.deepEqual(highlightSegments('axbc', '.').filter((s) => s.match).map((s) => s.text), []);
});

test('highlightSegments returns no match for text that does not contain the query', () => {
  assert.deepEqual(highlightSegments('Synthetic project', 'zzznotfound'), [{ key: 0, text: 'Synthetic project', match: false }]);
});

test('buildSearchResults orders pinned chats, pinned projects, unpinned projects, then recent chats', () => {
  const results = buildSearchResults(
    [{ id: 'pinned-chat-1' }],
    [{ id: 'pinned-project-1' }],
    [{ id: 'project-1' }, { id: 'project-2' }],
    [{ id: 'chat-1' }, { id: 'chat-2' }],
  );
  assert.deepEqual(results, [
    { kind: 'chat', id: 'pinned-chat-1' },
    { kind: 'project', id: 'pinned-project-1' },
    { kind: 'project', id: 'project-1' },
    { kind: 'project', id: 'project-2' },
    { kind: 'chat', id: 'chat-1' },
    { kind: 'chat', id: 'chat-2' },
  ]);
});

test('buildSearchResults tolerates every list being empty', () => {
  assert.deepEqual(buildSearchResults([], [], [], []), []);
});

test('destinations lead the keyboard order while chats and projects keep their order', () => {
  assert.deepEqual(buildSearchResults(
    [{ id: 'c1' }], [{ id: 'p1' }], [{ id: 'p2' }], [{ id: 'c2' }], [{ id: 'diary' }],
  ), [
    { kind: 'destination', id: 'diary' },
    { kind: 'chat', id: 'c1' },
    { kind: 'project', id: 'p1' },
    { kind: 'project', id: 'p2' },
    { kind: 'chat', id: 'c2' },
  ]);
});

test('destination matches use the visible localized label', () => {
  const destinations = [{ id: 'settings', label: 'Einstellungen' }, { id: 'diary', label: 'Tagebuch' }];
  assert.deepEqual(matchingDestinations(destinations, 'STELL'), [destinations[0]]);
  assert.deepEqual(matchingDestinations(destinations, 'diary'), []);
  assert.deepEqual(matchingDestinations(destinations, '  '), []);
});

test('searchResultKey distinguishes a chat and a project sharing the same id', () => {
  assert.notEqual(searchResultKey('chat', 'x'), searchResultKey('project', 'x'));
});

test('#2950 project files match by name, skip archived projects, and follow pages in the result order', () => {
  const projects = [
    { id: 'p1', name: 'QA one', files: [{ name: 'QA-File-1.md' }, { name: 'notes.txt' }] },
    { id: 'p2', name: 'QA two', archived: true, files: [{ name: 'qa-file-2.md' }] },
    { id: 'p3', name: 'QA three' },
  ];
  assert.deepEqual(matchingProjectFiles(projects, ' qa-file '), [{ id: 'p1/QA-File-1.md', projectId: 'p1', projectName: 'QA one', name: 'QA-File-1.md' }]);
  assert.deepEqual(matchingProjectFiles(projects, '  '), []);
  const many = [{ id: 'p', name: 'QA', files: Array.from({ length: 30 }, (_, i) => ({ name: `qa-${i}.md` })) }];
  assert.equal(matchingProjectFiles(many, 'qa').length, FILE_RESULTS_MAX);
  assert.deepEqual(buildSearchResults([], [], [{ id: 'p1' }], [], [{ id: 'd' }], [{ id: 's/pg' }], [{ id: 'p1/a.md' }]).map((r) => r.kind), ['destination', 'page', 'file', 'project']);
});

test('#2953 the server\'s file text answer is read strictly', () => {
  assert.deepEqual(parseProjectFileTextSearch({ files: [{ projectId: 'p1', name: 'qa.md', excerpt: 'a QA line', extra: 1 }], truncated: true }),
    { files: [{ projectId: 'p1', name: 'qa.md', excerpt: 'a QA line' }], truncated: true });
  // A row without a project or a name is dropped; a missing excerpt is an empty one; `truncated` must be exactly true.
  assert.deepEqual(parseProjectFileTextSearch({ files: [null, 'x', { projectId: 'p1' }, { name: 'qa.md' }, { projectId: '', name: 'qa.md' }, { projectId: 7, name: 'qa.md' }, { projectId: 'p1', name: 'qa.md', excerpt: 9 }], truncated: 'yes' }),
    { files: [{ projectId: 'p1', name: 'qa.md', excerpt: '' }], truncated: false });
  for (const odd of [null, undefined, 'not found', 404, [], { files: 'qa' }, { error: 'not found' }]) assert.deepEqual(parseProjectFileTextSearch(odd), { files: [], truncated: false });
});

test('#2953 files found by text follow the name matches, once each, in listed projects only, within the same maximum', () => {
  const projects = [{ id: 'p1', name: 'QA one' }, { id: 'p2', name: 'QA archived', archived: true }, { id: 'p3', name: 'QA three' }];
  const byName = [{ id: 'p1/qa-plan.md', projectId: 'p1', projectName: 'QA one', name: 'qa-plan.md' }, { id: 'p3/qa-notes.md', projectId: 'p3', projectName: 'QA three', name: 'qa-notes.md' }];
  // No text answer (the route is missing, failed, or has not answered yet): exactly the name matches.
  assert.deepEqual(mergeProjectFileHits(byName, [], projects), byName);
  const byText = [
    { projectId: 'p3', name: 'qa-notes.md', excerpt: 'the qa budget' },   // also matched by name: one row, with the excerpt
    { projectId: 'p1', name: 'report.pdf', excerpt: '…page 2 qa…' },
    { projectId: 'p1', name: 'report.pdf', excerpt: 'again' },            // the same file twice: once
    { projectId: 'p2', name: 'old.md', excerpt: 'qa' },                   // archived project
    { projectId: 'gone', name: 'x.md', excerpt: 'qa' },                   // a project the person does not have
    { projectId: 'p3', name: 'plain.txt', excerpt: '' },
  ];
  assert.deepEqual(mergeProjectFileHits(byName, byText, projects), [
    { id: 'p1/qa-plan.md', projectId: 'p1', projectName: 'QA one', name: 'qa-plan.md' },
    { id: 'p3/qa-notes.md', projectId: 'p3', projectName: 'QA three', name: 'qa-notes.md', excerpt: 'the qa budget' },
    { id: 'p1/report.pdf', projectId: 'p1', projectName: 'QA one', name: 'report.pdf', excerpt: '…page 2 qa…' },
    { id: 'p3/plain.txt', projectId: 'p3', projectName: 'QA three', name: 'plain.txt' },
  ]);
  const many = Array.from({ length: 30 }, (_, i) => ({ projectId: 'p1', name: `qa-${i}.md`, excerpt: 'qa' }));
  const merged = mergeProjectFileHits(byName, many, projects);
  assert.equal(merged.length, FILE_RESULTS_MAX);
  assert.equal(mergeProjectFileHits(byName, many, projects, FILE_RESULTS_MAX + 1).length, FILE_RESULTS_MAX + 1, 'one more, for whoever has to say that the list is cut');
  assert.deepEqual(merged.slice(0, 2).map((f) => f.id), ['p1/qa-plan.md', 'p3/qa-notes.md'], 'the name matches keep their places');
});

test('#2953 a server without the search is asked once and then leaves the names alone; other failures are no match', async () => {
  const asked = [];
  const answers = [];
  const session = createProjectFileTextSearch(async (url) => { asked.push(url); return answers.shift(); });
  const reply = (status, body) => ({ status, json: async () => { if (body === undefined) throw new SyntaxError('not JSON'); return body; } });
  const none = { files: [], truncated: false };
  // A 200 in the expected shape; the query is encoded.
  answers.push(reply(200, { files: [{ projectId: 'p1', name: 'qa.md', excerpt: 'qa & more' }], truncated: true }));
  assert.deepEqual(await session.search('qa & more?'), { files: [{ projectId: 'p1', name: 'qa.md', excerpt: 'qa & more' }], truncated: true });
  assert.deepEqual(asked, ['/api/workspace/search?q=qa%20%26%20more%3F']);
  // Not a 200, a 200 that is not JSON, a 200 of another shape: no match, no error, and the server is asked again next time.
  for (const answer of [reply(500, { error: 'Internal error' }), reply(502, undefined), reply(400, { error: 'Search for at most 200 characters.' }), reply(204, undefined), reply(200, undefined), { ...reply(200, { chats: [] }), shape: true }]) {
    answers.push(answer);
    assert.deepEqual(await session.search('qa'), answer.shape ? none : { ...none, failed: true });
    assert.equal(session.offered(), true);
  }
  assert.equal(asked.length, 7);
  // 404: the route is not there. Nothing is shown, and it is not asked again.
  answers.push(reply(404, { error: 'not found' }));
  assert.deepEqual(await session.search('qa'), none);
  assert.equal(session.offered(), false);
  assert.deepEqual(await session.search('qa again'), none);
  assert.equal(asked.length, 8, 'no request after the 404');
  // A request that cannot be made rejects; the search box catches it (v2-file-text-search-4500.test.cjs).
  const failing = createProjectFileTextSearch(async () => { throw new TypeError('network'); });
  await assert.rejects(failing.search('qa'), /network/);
  assert.equal(failing.offered(), true);
});
