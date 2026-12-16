'use strict';
// #4069: a project file opens to be read (it could only be deleted), and the project's own actions offer "Delete project…" like the library does.
// jsdom through Vite SSR with a fetch stub; layout is not covered.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer } = require('./v2-dom-harness.cjs');
const { openProject, count, json } = require('./v2-project-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const FILES = [
  { name: 'notes.md', chars: 40 },
  { name: 'list.txt', chars: 12 },
  { name: 'scan.pdf', chars: 0, content: '', document: { state: 'failed' } },
  { name: 'gone.txt', chars: 9 },
  { name: 'long.txt', chars: 100050 },
  { name: 'blank.txt', chars: 0 },
];
const TEXT = { 'notes.md': '# Shopping\n\nBuy **rice**.\n\n<img src=x onerror=alert(1)>', 'list.txt': '- one <b>two</b>', 'long.txt': 'a'.repeat(100000) + 'THE-END', 'blank.txt': '  ' };

const routes = (rel) => {
  const [path, query] = rel.split('?');
  if (path === '/api/projects/p1/sources/text') {
    const name = new URLSearchParams(query).get('name');
    return name in TEXT ? { name, content: TEXT[name], chars: TEXT[name].length } : json({ error: 'The text of this source is missing. Re-upload or refresh it.', code: 'SOURCE_TEXT_MISSING' }, 404);
  }
  return undefined;
};

const previewButton = (d, name) => d.q(`button[aria-label="Preview ${name}"]`);
const dialog = (d) => d.q('[role="dialog"]');
const close = async (d) => { await d.click(d.q('[role="dialog"] [data-slot="dialog-close"]')); await d.settle(150); };
const open = async (d, name) => { await d.click(previewButton(d, name)); await d.settle(200); };
const textReads = (d) => count(d.requests, /sources\/text/);

test('a project file opens in a dialog: Markdown is drawn, other text is shown as written, and nothing in it becomes markup', async () => {
  await openProject(server, { project: { files: FILES }, routes }, async (d) => {
    assert.ok(previewButton(d, 'notes.md'), 'the name opens the file');
    assert.equal(textReads(d), 0, 'no text is read until asked');
    assert.ok(d.q('button[aria-label="Delete notes.md"], button[aria-label="Remove notes.md"]'), 'Delete is still there');

    await open(d, 'notes.md');
    assert.match(dialog(d).textContent, /notes\.md/);
    assert.ok(dialog(d).querySelector('.markdown-preview strong'), 'Markdown is drawn');
    assert.ok(!dialog(d).querySelector('img'), 'raw HTML stays text');
    await close(d);
    assert.ok(!dialog(d));

    await open(d, 'list.txt');
    assert.equal(dialog(d).querySelector('pre').textContent, '- one <b>two</b>');
    assert.ok(!dialog(d).querySelector('pre b'));
    assert.equal(textReads(d), 2);
  });
});

test('a long file is cut with a note, an empty one says so, and a file with no readable text offers no preview', async () => {
  await openProject(server, { project: { files: FILES }, routes }, async (d) => {
    assert.ok(!previewButton(d, 'scan.pdf'), 'nothing to show for an unreadable file');
    await open(d, 'long.txt');
    assert.equal(dialog(d).querySelector('pre').textContent.length, 100000);
    assert.match(dialog(d).textContent, /Only the start of this long file is shown\./);
    await close(d);
    await open(d, 'blank.txt');
    assert.match(dialog(d).textContent, /This file has no text to show\./);
  });
});

test('a failed read says why in the dialog and can be tried again', async () => {
  await openProject(server, { project: { files: FILES }, routes }, async (d) => {
    await open(d, 'gone.txt');
    assert.match(dialog(d).querySelector('[role="alert"]').textContent, /The text of this source is missing/);
    const before = textReads(d);
    await d.click([...dialog(d).querySelectorAll('button')].find((b) => b.textContent.trim() === 'Try again'));
    await d.settle(200);
    assert.equal(textReads(d), before + 1);
    assert.ok(dialog(d).querySelector('[role="alert"]'));
  });
});

const openActions = async (d) => {
  const trigger = d.q('button[aria-label="Project actions"]');
  await d.act(async () => { trigger.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
  await d.settle(150);
};
const menuItem = (d, label) => d.qa('[role="menuitem"]').find((i) => i.textContent.trim() === label);
const deletes = (d) => count(d.requests, /\/api\/projects\/p1$/, 'DELETE');

test('Project actions offers Delete project…: it asks first, Cancel changes nothing, confirming deletes and returns to the projects list', async () => {
  const own = (rel, method) => (rel === '/api/projects/p1' && method === 'DELETE' ? { ok: true } : undefined);
  await openProject(server, { routes: own }, async (d) => {
    await openActions(d);
    await d.click(menuItem(d, 'Delete project…'));
    assert.match(d.q('[role="alertdialog"]').textContent, /Kitchen/);
    await d.click(d.dialogButton('Cancel'));
    await d.settle(150);
    assert.equal(deletes(d), 0);

    await openActions(d);
    await d.click(menuItem(d, 'Delete project…'));
    await d.click([...d.q('[role="alertdialog"]').querySelectorAll('button')].find((b) => b.textContent.trim() !== 'Cancel'));
    await d.settle(300);
    assert.equal(deletes(d), 1);
    assert.equal(d.w.location.hash, '#/projects');
  });
});

test('a delete the server refuses leaves the project on screen with plain words', async () => {
  const own = (rel, method) => (rel === '/api/projects/p1' && method === 'DELETE' ? json({ error: 'boom' }, 500) : undefined);
  await openProject(server, { routes: own }, async (d) => {
    await openActions(d);
    await d.click(menuItem(d, 'Delete project…'));
    await d.click([...d.q('[role="alertdialog"]').querySelectorAll('button')].find((b) => b.textContent.trim() !== 'Cancel'));
    await d.settle(300);
    assert.equal(deletes(d), 1);
    assert.equal(d.w.location.hash, '#/projects/p1');
    assert.ok(d.qa('[role="alert"]').some((a) => /delete/i.test(a.textContent) && !/boom|\/api\//.test(a.textContent)));
  });
});
