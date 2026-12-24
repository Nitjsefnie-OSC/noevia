'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { listedHits } = require('./listed-hits.cjs');

test('a hit whose file is no longer in the project is dropped, the others keep their order', () => {
  const hits = [{ file: 'b.md', body: '1' }, { file: 'Notes/Diary/a.md', body: 'made up' }, { file: 'a.md', body: '2' }];
  assert.deepEqual(listedHits({ files: [{ name: 'a.md' }, { name: 'b.md' }, null, {}] }, hits).map((h) => h.body), ['1', '2']);
  for (const project of [null, undefined, {}, { files: 'x' }, { files: [] }]) assert.deepEqual(listedHits(project, hits), []);
  assert.deepEqual(listedHits({ files: [{ name: 'a.md' }] }, null), []);
});

test('every search of the index in index.cjs goes through it', () => {
  const code = fs.readFileSync(path.join(__dirname, 'index.cjs'), 'utf8');
  const searches = code.split('\n').filter((l) => l.includes('rag.searchProject('));
  assert.equal(searches.length, 2);
  for (const l of searches) assert.match(l, /listedHits\(.*await rag\.searchProject\(/);
});
