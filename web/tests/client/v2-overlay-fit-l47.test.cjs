'use strict';
// L47 mobile and landscape sweep: the dialog and sheet primitives own their height and keep Close on screen, no caller takes that away, and a jump
// to a section scrolls only the pane that holds it. Layout itself is checked in a real browser at 568x320 by qa/v2-overlays-l47.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const SRC = path.join(__dirname, '..', '..', 'src', 'v2');
const UI = path.join(SRC, 'components', 'ui');
const files = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(path.join(dir, e.name)) : /\.tsx?$/.test(e.name) ? [path.join(dir, e.name)] : []));
const outside = files(SRC).filter((f) => !f.startsWith(UI)).map((f) => [path.relative(SRC, f), fs.readFileSync(f, 'utf8')]);

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('every dialog and sheet goes through the shared primitives', () => {
  const own = outside.filter(([, s]) => /import\s*\{[^}]*\b(Dialog|AlertDialog)\b[^}]*\}\s*from 'radix-ui'/.test(s)).map(([f]) => f);
  assert.deepEqual(own, []);
});

// The whole opening tag, however many lines it takes: up to the `>` that is not inside braces or quotes.
function openingTag(source, from) {
  let depth = 0;
  let quote = '';
  for (let i = from; i < source.length; i += 1) {
    const c = source[i];
    if (quote) { if (c === quote && source[i - 1] !== '\\') quote = ''; continue; }
    if (c === '/' && source[i + 1] === '/') { i = source.indexOf('\n', i); continue; }
    if (c === '/' && source[i + 1] === '*') { i = source.indexOf('*/', i) + 1; continue; }
    if (c === '"' || c === "'" || c === '`') quote = c;
    else if (c === '{') depth += 1;
    else if (c === '}') depth -= 1;
    else if (c === '>' && depth === 0) return source.slice(from, i + 1);
  }
  return source.slice(from);
}
// Every class the tag names, whether className is a string or an expression such as cn(...).
function classNames(tag) {
  const at = tag.indexOf('className=');
  if (at < 0) return '';
  const rest = tag.slice(at + 'className='.length);
  if (rest[0] === '"') return rest.slice(1, rest.indexOf('"', 1));
  let depth = 0;
  let end = 0;
  while (end < rest.length) { depth += rest[end] === '{' ? 1 : rest[end] === '}' ? -1 : 0; end += 1; if (depth === 0) break; }
  return [...rest.slice(0, end).matchAll(/'([^']*)'|"([^"]*)"|`([^`]*)`/g)].map((m) => m[1] ?? m[2] ?? m[3]).join(' ');
}
// The Settings dialog is larger than the others and scrolls its own pane; its height is checked in the browser with a keyboard up.
// overflow-clip, not hidden: a clip box cannot be scrolled by focus or scrollIntoView, so its header and Close stay put (S3).
const OWN_SIZE = { 'shell/SettingsDialog.tsx': ['h-settings', 'overflow-clip'] };

test('the guardrail reads a whole opening tag, not its first line', () => {
  const source = '<DialogContent\n  onOpenAutoFocus={(e) => e.preventDefault()}\n  className={cn("a", wide && \'max-h-screen\')}\n>\n  <p className="h-4" />';
  assert.equal(classNames(openingTag(source, 0)), 'a max-h-screen');
});

test('no dialog or sheet overrides the height, position or scrolling its primitive gives it', () => {
  let seen = 0;
  const bad = [];
  for (const [file, source] of outside) {
    for (const tag of source.matchAll(/<(DialogContent|SheetContent|AlertDialogContent)\b/g)) {
      seen += 1;
      const classes = classNames(openingTag(source, tag.index));
      const taken = classes.split(/\s+/).filter((c) => /^([a-z-]+:)*(max-h-|min-h-|h-|top-|bottom-|inset-|overflow-|translate-)/.test(c));
      const allowed = OWN_SIZE[file] ?? [];
      if (taken.some((c) => !allowed.includes(c))) bad.push(`${file}: ${taken.join(' ')}`);
      // The pinned heading reaches the edges by undoing the dialog's own p-6, so a dialog with that heading keeps that padding.
      const padded = classes.split(/\s+/).filter((c) => /(^|:)!?p[xytlr]?-/.test(c));
      if (padded.length && tag[1] === 'DialogContent' && source.includes('<DialogHeader')) bad.push(`${file}: ${padded.join(' ')}`);
    }
  }
  assert.ok(seen > 30, `the scan found the dialogs (${seen})`);
  assert.deepEqual(bad, []);
});

const focusable = (root) => [...root.querySelectorAll('button, input, textarea, select, a[href]')];

test('a dialog fits the visible screen, scrolls inside, and keeps Close pinned and last in the tab order', async () => {
  await withDom(server, { hash: '#/chat', handler: () => undefined }, async (d) => {
    const ui = await d.ssr('/src/v2/components/ui/dialog.tsx');
    const h = d.React.createElement;
    await d.mount(h(ui.Dialog, { open: true }, h(ui.DialogContent, null,
      h(ui.DialogHeader, null, h(ui.DialogTitle, null, 'Title'), h(ui.DialogDescription, null, 'About')), h('input', { 'aria-label': 'Name' }))));
    const content = await d.waitFor(() => d.q('[data-slot="dialog-content"]'), { what: 'the dialog' });
    for (const c of ['max-h-overlay', 'w-overlay', 'top-overlay', 'overflow-y-auto']) assert.ok(content.classList.contains(c), c);
    const pin = content.querySelector('[data-slot="dialog-close-pin"]');
    assert.ok(pin.classList.contains('sticky') && pin.querySelector('[data-slot="dialog-close"]'), 'Close sits in the sticky row');
    assert.ok(content.querySelector('[data-slot="dialog-header"]').classList.contains('sticky'), 'the heading is pinned');
    assert.equal(focusable(content).at(-1).getAttribute('data-slot'), 'dialog-close');
    assert.equal(d.w.document.activeElement.getAttribute('aria-label'), 'Name', 'opening still lands in the first field');
  });
});

test('a sheet scrolls when it has to and keeps Close pinned', async () => {
  await withDom(server, { hash: '#/chat', handler: () => undefined }, async (d) => {
    const ui = await d.ssr('/src/v2/components/ui/sheet.tsx');
    const h = d.React.createElement;
    await d.mount(h(ui.Sheet, { open: true }, h(ui.SheetContent, { side: 'right' }, h(ui.SheetTitle, null, 'Title'), h(ui.SheetDescription, null, 'About'), h('button', null, 'Body'))));
    const content = await d.waitFor(() => d.q('[data-slot="sheet-content"]'), { what: 'the sheet' });
    for (const c of ['overflow-y-auto', 'inset-y-visible', 'pt-safe', 'pr-safe']) assert.ok(content.classList.contains(c), c);
    assert.ok(content.querySelector('[data-slot="sheet-close-pin"]').classList.contains('sticky'));
    assert.equal(focusable(content).at(-1).getAttribute('data-slot'), 'sheet-close');
  });
});

test('the height a dialog may take subtracts the notch and follows the visible screen', () => {
  const tokens = fs.readFileSync(path.join(SRC, 'tokens.css'), 'utf8');
  const rule = /@utility max-h-overlay \{[^\n]*/.exec(tokens)?.[0] ?? '';
  for (const part of ['--visible-viewport-height', 'safe-area-inset-top', 'safe-area-inset-bottom']) assert.ok(rule.includes(part), part);
});

test('jumping to a section moves its own pane and never calls scrollIntoView, which would move the app frame', async () => {
  await withDom(server, { hash: '#/chat', handler: () => undefined }, async (d) => {
    const { scrollPaneTo } = await d.ssr('/src/v2/lib/scroll-pane.ts');
    const doc = d.w.document;
    const pane = doc.createElement('div'); pane.style.overflowY = 'auto';
    const section = doc.createElement('section');
    pane.appendChild(section); doc.body.appendChild(pane);
    let intoView = 0;
    section.scrollIntoView = () => { intoView += 1; };
    section.getBoundingClientRect = () => ({ top: 120 });
    pane.getBoundingClientRect = () => ({ top: 20 });
    scrollPaneTo(section);
    assert.equal(pane.scrollTop, 100);
    assert.equal(intoView, 0);
    pane.remove();
  });
});
