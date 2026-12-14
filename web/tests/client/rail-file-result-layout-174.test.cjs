'use strict';
// noevia-web#174 (port of noevia#2964 / #3476): a file found by the v2 rail search showed "file · project" as ONE truncated
// span, so a long file name hid the project and two projects "QA search many" / "QA search many B" looked the same. The
// row now stacks the two, each truncating on its own line, the whole text still in the title tooltip. Components are not
// rendered in node tests, so the markup is pinned from source (like rail-sign-out-error); the pixel proof is the QA
// screenshots at 1280 and 768 px.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const rail = fs.readFileSync(path.join(root, 'src/v2/shell/Rail.tsx'), 'utf8');
const start = rail.indexOf('{fileMatches.map((f) => (');
const block = rail.slice(start, rail.indexOf('))}', start));

test('the file result row is found and still opens the project on click', () => {
  assert.ok(start > -1 && block.length > 100, 'found the file results markup');
  assert.match(block, /onClick=\{\(\) => go\('projects', f\.projectId\)\}/);
  assert.match(block, /<button key=\{`\$\{f\.projectId\}:\$\{f\.file\}`\} type="button"/);
});

test('file name and project label are two separate truncating lines, not one shared span', () => {
  const name = /<span className="truncate"[^>]*>\{f\.file\}<\/span>/.exec(block);
  const project = /<span className="truncate text-xs text-fg-subtle"[^>]*>\{f\.projectName\}<\/span>/.exec(block);
  assert.ok(name, 'the file name has its own truncate span');
  assert.ok(project, 'the project name has its own truncate span in the subtle text-xs tone');
  assert.ok(name.index < project.index, 'name first, project under it');
  assert.match(block, /flex min-w-0 flex-1 flex-col/, 'the two lines are stacked in a column that can shrink');
  assert.doesNotMatch(block, /·/, 'no "·" run-on separator left');
});

test('only this row grows: it uses the row base with min-h-row, never the fixed h-row (tailwind-merge cannot drop h-row)', () => {
  assert.match(block, /cn\(LIST_ROW_BASE, 'min-h-row py-1.5 text-fg-muted'\)/);
  assert.doesNotMatch(block, /LIST_ROW,|(?<![-\w])h-row/, 'no fixed-height class on the file result row');
  assert.doesNotMatch(rail.match(/const LIST_ROW_BASE = '[^']*'/)[0], /(?<![-\w])h-row/, 'the shared base carries no height');
  assert.match(rail, /const LIST_ROW = LIST_ROW_BASE;/, 'every other list row is the same .recent row (prototype port)');
});

test('the title tooltip still carries both the file and the project', () => {
  assert.match(block, /title=\{t\('rail\.fileInProject', \{ file: f\.file, project: f\.projectName \}\)\}/);
});

// Review residual of #178: a screen reader read "file" and "project" as one run of words.
test('a visually hidden comma separates the file name from the project for screen readers, between the two spans', () => {
  const name = block.indexOf('data-testid="rail-file-name"');
  const sep = block.indexOf('<span className="sr-only">, </span>');
  const project = block.indexOf('data-testid="rail-file-project"');
  assert.ok(sep > -1, 'an sr-only separator exists');
  assert.ok(name < sep && sep < project, 'it sits between the name and the project');
  assert.doesNotMatch(block, /aria-label=/, 'the visible text is not duplicated in an aria-label');
  assert.match(block, /title=\{t\('rail\.fileInProject'/, 'the tooltip is unchanged');
});
