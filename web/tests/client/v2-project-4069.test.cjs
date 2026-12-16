'use strict';
// #4069: a project file opens to be read (it could only be deleted), and the project's own actions offer "Delete project…" like the library does.
// jsdom through Vite SSR with a fetch stub; layout is not covered.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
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

const previewButton = (d, name) => d.qa('button[data-file-preview]').find((b) => b.textContent.startsWith(`Preview ${name}`));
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

test('the preview button keeps the file status in its name, and the dialog fits a short screen by scrolling', async () => {
  await openProject(server, { project: { files: FILES }, routes }, async (d) => {
    const button = previewButton(d, 'notes.md');
    assert.equal(button.getAttribute('aria-label'), null, 'an aria-label would hide the status');
    assert.ok(button.textContent.length > 'Preview notes.md'.length, button.textContent);
    await open(d, 'notes.md');
    assert.match(dialog(d).className, /\bmax-h-overlay\b/); // the shared dialog owns the height since L47
    assert.match(dialog(d).className, /\boverflow-y-auto\b/);
  });
});

test('.markdown is drawn like .md, and the source of either can be shown', async () => {
  const source = '<!-- only a comment -->\n# Title';
  const own = (rel) => (rel.startsWith('/api/projects/p1/sources/text') ? { content: source } : undefined);
  await openProject(server, { project: { files: [{ name: 'guide.markdown', chars: 30 }] }, routes: own }, async (d) => {
    await open(d, 'guide.markdown');
    assert.ok(dialog(d).querySelector('.markdown-preview'));
    const toggle = [...dialog(d).querySelectorAll('button')].find((b) => b.textContent.trim() === 'Show source');
    assert.equal(toggle.getAttribute('aria-pressed'), 'false');
    await d.click(toggle);
    assert.equal(toggle.getAttribute('aria-pressed'), 'true');
    assert.equal(dialog(d).querySelector('pre').textContent, source);
    assert.ok(!dialog(d).querySelector('.markdown-preview'));
    await d.click(toggle);
    assert.ok(dialog(d).querySelector('.markdown-preview'));
  });
});

test('a file name with & and # is read by its whole name', async () => {
  const name = 'fish & chips #2.txt';
  const own = (rel) => {
    const [path, query] = rel.split('?');
    if (path !== '/api/projects/p1/sources/text') return undefined;
    const asked = new URLSearchParams(query).get('name');
    return asked === name ? { content: 'salt and vinegar' } : json({ error: `no ${asked}` }, 404);
  };
  await openProject(server, { project: { files: [{ name, chars: 16 }] }, routes: own }, async (d) => {
    await open(d, name);
    assert.equal(dialog(d).querySelector('pre').textContent, 'salt and vinegar');
  });
});

test('a picture opens as a picture, without reading any text', async () => {
  await openProject(server, { project: { assets: [{ id: 'a1', name: 'photo.png', bytes: 10 }] }, routes }, async (d) => {
    await open(d, 'photo.png');
    const img = dialog(d).querySelector('img');
    assert.match(img.getAttribute('src'), /\/api\/projects\/p1\/.*a1/);
    assert.equal(img.getAttribute('alt'), 'Preview photo.png');
    assert.equal(textReads(d), 0);
  });
});

test('an answer that arrives after the dialog has moved on is ignored', async () => {
  let answerFirst;
  const handler = (rel) => {
    if (rel.startsWith('/api/projects/p1/sources/text')) return new Promise((resolve) => { answerFirst = resolve; });
    if (rel.startsWith('/api/projects/p2/sources/text')) return { content: 'second' };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { FilePreview } = await d.ssr('/src/v2/components/FilePreview.tsx');
    const row = { key: 'one.txt', name: 'one.txt', label: 'one.txt', path: 'one.txt', kind: 'file', unreadable: false };
    const show = (projectId) => d.mount(d.React.createElement(FilePreview, { projectId, row, onClose() {} }));
    await show('p1');
    await d.settle(100);
    await show('p2');
    await d.settle(100);
    await d.act(async () => { answerFirst({ content: 'first' }); await new Promise((r) => setTimeout(r, 50)); });
    assert.equal(d.q('[role="dialog"] pre').textContent, 'second');
  });
});

/** The workspace reads made after the DELETE went out. */
const readsAfterDelete = (d) => {
  const at = d.requests.findIndex((r) => r.method === 'DELETE');
  return at < 0 ? 0 : count(d.requests.slice(at + 1), /\/api\/workspace/);
};
const confirmDelete = async (d) => {
  await d.click([...d.q('[role="alertdialog"]').querySelectorAll('button')].find((b) => b.textContent.trim() !== 'Cancel'));
  await d.settle(300);
};
const okDelete = (rel, method) => (rel === '/api/projects/p1' && method === 'DELETE' ? { ok: true } : undefined);

test('after a delete from Project actions the projects are read again', async () => {
  await openProject(server, { routes: okDelete }, async (d) => {
    await openActions(d);
    assert.ok(menuItem(d, 'Delete project…').querySelector('svg'), 'it carries the trash icon');
    await d.click(menuItem(d, 'Delete project…'));
    await confirmDelete(d);
    assert.ok(readsAfterDelete(d) > 0);
  });
});

test('Delete project… in the projects list asks, deletes and reads the list again', async () => {
  await openProject(server, { routes: okDelete }, async (d) => {
    await d.act(async () => { d.w.location.hash = '#/projects'; d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); });
    await d.settle(250);
    const trigger = d.q('button[aria-label="Kitchen actions"]');
    await d.act(async () => { trigger.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    await d.settle(150);
    await d.click(menuItem(d, 'Delete project…'));
    assert.match(d.q('[role="alertdialog"]').textContent, /Kitchen/);
    await confirmDelete(d);
    assert.equal(deletes(d), 1);
    assert.ok(readsAfterDelete(d) > 0);
  });
});

test('Markdown that is only comments shows what is written, with no toggle and no blank box', async () => {
  const source = '<!-- only a comment -->\n\n<!-- and\n another -->';
  const own = (rel) => (rel.startsWith('/api/projects/p1/sources/text') ? { content: source } : undefined);
  await openProject(server, { project: { files: [{ name: 'hidden.md', chars: 30 }] }, routes: own }, async (d) => {
    await open(d, 'hidden.md');
    assert.equal(dialog(d).querySelector('pre').textContent, source);
    assert.ok(!dialog(d).querySelector('.markdown-preview'));
    assert.equal(dialog(d).querySelector('button[aria-pressed]'), null);
  });
});

test('the source toggle shows that it is on', async () => {
  await openProject(server, { project: { files: FILES }, routes }, async (d) => {
    await open(d, 'notes.md');
    const toggle = dialog(d).querySelector('button[aria-pressed]');
    assert.equal(toggle.querySelector('svg'), null);
    await d.click(toggle);
    assert.ok(toggle.querySelector('svg'), 'a mark while the source is shown');
    await d.click(toggle);
    assert.equal(toggle.querySelector('svg'), null);
  });
});

test('a comment above the first heading leaves no empty gap over it', async () => {
  const source = '<!-- a note -->\n\n# Title\n\nwords';
  const own = (rel) => (rel.startsWith('/api/projects/p1/sources/text') ? { content: source } : undefined);
  await openProject(server, { project: { files: [{ name: 'top.md', chars: 30 }] }, routes: own }, async (d) => {
    await open(d, 'top.md');
    assert.equal(dialog(d).querySelector('.markdown-preview').firstElementChild.textContent, 'Title');
  });
});

