'use strict';
// noevia-web#174 (port of noevia#2964 / #3476): a file found by search showed "file · project" as ONE truncated span, so a long file name hid the project and
// two projects "QA search many" / "QA search many B" looked the same. The result now keeps the two apart, each truncating on its own, the whole text in the
// title tooltip, and a screen reader hears a comma between them. Search moved from the rail's inline field to the ⌘K palette (L38 PR 3), so the markup
// pinned here is the palette row. Components are not rendered in node tests, so the markup is pinned from source (like rail-sign-out-error).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const palette = fs.readFileSync(path.join(root, 'src/v2/shell/CommandPalette.tsx'), 'utf8');
const rail = fs.readFileSync(path.join(root, 'src/v2/shell/Rail.tsx'), 'utf8');
const css = fs.readFileSync(path.join(root, 'src/v2/tokens.css'), 'utf8');
const start = palette.indexOf("<button key={item.key}");
const block = palette.slice(start, palette.indexOf('</button>', start));

test('a file result is found by the palette and opens that file in its project on click', () => {
  assert.match(palette, /const byName = fileHits\(projects, q, FILE_RESULTS_MAX \+ 1\)\.map/);
  assert.match(palette, /run: \(\) => goPath\('projects', f\.projectId, 'file', f\.name\)/);
  assert.ok(start > -1 && block.length > 100, 'found the result row markup');
  assert.match(block, /onClick=\{\(\) => choose\(item\)\}/);
});

test('file name and project label are two separate truncating lines, not one shared span', () => {
  const name = block.indexOf('data-testid="palette-label"');
  const project = block.indexOf('data-testid="palette-hint"');
  assert.ok(name > -1 && project > name, 'the file name has its own span, the project name its own after it');
  assert.match(block, /<span className="ell" data-testid="palette-label">\{item\.label\}<\/span>/);
  assert.match(block, /<span className="hint ell" data-testid="palette-hint">\{item\.hint\}<\/span>/);
  assert.doesNotMatch(block, /·/, 'no "·" run-on separator');
  assert.match(css, /\.palette-row \.ell \{[^}]*min-width: 0[^}]*text-overflow: ellipsis/, 'each span truncates on its own');
});

test('the result row never uses a fixed-height class that would clip a long file name', () => {
  assert.doesNotMatch(block, /(?<![-\w])h-row/);
  assert.match(css, /\.palette-row \{[^}]*min-height: var\(--row-h\)/, 'a minimum, not a fixed height');
  assert.doesNotMatch(rail, /fileMatches/, 'the rail no longer carries a file search of its own');
});

test('the title tooltip carries both the file and the project', () => {
  assert.match(palette, /title: t\('rail\.fileInProject', \{ file: f\.name, project: f\.projectName \}\)/);
  assert.match(block, /title=\{item\.title\}/);
});

test('a visually hidden comma separates the file name from the project for screen readers, between the two spans', () => {
  const name = block.indexOf('data-testid="palette-label"');
  const sep = block.indexOf('<span className="sr-only">, </span>');
  const project = block.indexOf('data-testid="palette-hint"');
  assert.ok(sep > -1, 'an sr-only separator exists');
  assert.ok(name < sep && sep < project, 'it sits between the name and the project');
  assert.doesNotMatch(block, /aria-label=/, 'the visible text is not duplicated in an aria-label');
});
