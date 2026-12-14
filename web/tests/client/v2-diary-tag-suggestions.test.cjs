'use strict';
// Diary tag suggestions (whole-UI row 19, D4): the open file's "Suggest tags" panel. Suggestions are asked for only on request, listed
// as chips, Add puts the tag into the editor text (saving stays the person's own versioned save), Dismiss drops the chip and
// writes nothing, and an empty answer and a failed one are each said plainly. Synthetic text only; jsdom through Vite SSR against an
// in-memory Diary and a scripted suggestions route (not a real browser: layout is covered by the screenshot run).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const NOTE = '# Kayaking\n\nKayaking on the river. The river was calm.\n';

function makeHandler(files, suggest) {
  const writes = [];
  const handler = (rel, method, body, requests) => {
    if (rel === '/api/diary/tag-suggestions') return suggest(body, requests.filter((r) => r.url === rel).length);
    if (rel.startsWith('/api/diary/files')) {
      return { files: Object.keys(files).map((p) => ({ name: p, path: p, isDir: false })) };
    }
    if (rel === '/api/diary/file') {
      if (method === 'PUT') { writes.push(body); files[body.path] = body.content; return { path: body.path, content: body.content, version: 'v2' }; }
      const p = (body && body.path) || '';
      return p in files ? { path: p, content: files[p], version: 'v1' } : { path: p, content: null, version: null };
    }
    return undefined;
  };
  return { handler, writes };
}

async function openTrip(d) {
  const { invalidateFileListings } = await d.ssr('/src/shared/diary-workspace.ts');
  invalidateFileListings();
  const { DiaryFiles } = await d.ssr('/src/v2/surfaces/DiaryFiles.tsx');
  const storage = { health: { state: 'ok', status: { mode: 'managed', health: 'ok' } }, refresh: () => {} };
  await d.mount(d.React.createElement(DiaryFiles, { userId: 'u1', storage, active: true }));
  await d.settle(150);
  await d.click(d.byText('nav button', 'Trip.md'));
  await d.waitFor(() => d.q('textarea'), { what: 'the editor' });
  await d.settle(60);
}
const suggestButton = (d) => d.qa('[data-diary-tag-suggestions] button').find((b) => /Suggest/.test(b.textContent));
const chips = (d) => d.qa('[data-diary-tag-suggestion]').map((c) => c.getAttribute('data-diary-tag-suggestion'));
const chipButton = (d, tag, label) => d.q(`[data-diary-tag-suggestion="${tag}"] button[aria-label^="${label}"]`);
const asked = (d) => d.requests.filter((r) => r.url === '/api/diary/tag-suggestions');

test('addTagToText adds one hashtag the Diary filter reads, once, without touching the writing', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/diary-tag-suggest.ts');
  const { markdownTags } = await server.ssrLoadModule('/src/shared/diary-file-search.ts');
  const out = m.addTagToText(NOTE, 'River');
  assert.equal(out, `${NOTE.trimEnd()}\n\n#river\n`);
  assert.ok(markdownTags(out).includes('river'));
  assert.equal(m.addTagToText(out, 'river'), out, 'a tag the file already has is not added twice');
  assert.equal(m.addTagToText(out, '#kayak'), `${NOTE.trimEnd()}\n\n#river #kayak\n`, 'joins an ending line of hashtags');
  assert.equal(m.addTagToText('---\ntags: [river]\n---\nHi', 'river'), '---\ntags: [river]\n---\nHi', 'a frontmatter tag counts');
  assert.equal(m.addTagToText('', 'river'), '#river\n');
  assert.equal(m.addTagToText(NOTE, 'not a tag!'), NOTE, 'a bad tag changes nothing');
  assert.deepEqual(m.readSuggestions({ suggestions: [{ tag: '#River', score: 4 }, { tag: 'river' }, { tag: 'bad tag' }, 7] }), [{ tag: 'river', score: 4 }]);
  assert.equal(m.readSuggestions({}), null, 'an answer without a list is unreadable, not empty');
  assert.equal(m.readSuggestions(null), null);
});

test('nothing is asked until "Suggest tags" is pressed; then the suggestions appear', async () => {
  const files = { 'Trip.md': NOTE };
  const { handler } = makeHandler(files, () => ({ path: 'Trip.md', source: 'saved-text', suggestions: [{ tag: 'kayaking', score: 5 }, { tag: 'river', score: 3 }] }));
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await openTrip(d);
    assert.ok(suggestButton(d), 'the control is there');
    assert.equal(asked(d).length, 0, 'nothing asked on open');
    assert.deepEqual(chips(d), []);
    await d.click(suggestButton(d));
    await d.waitFor(() => chips(d).length === 2, { what: 'suggestions' });
    assert.deepEqual(chips(d), ['kayaking', 'river']);
    assert.equal(asked(d).length, 1);
    assert.deepEqual(asked(d)[0].body, { path: 'Trip.md' });
    assert.match(d.q('[data-diary-tag-suggestions]').textContent, /No model, nothing leaves it/);
  });
});

test('Add puts the tag in the editor (not saved yet) and removes the chip; saving writes it', async () => {
  const files = { 'Trip.md': NOTE };
  const { handler, writes } = makeHandler(files, () => ({ path: 'Trip.md', source: 'saved-text', suggestions: [{ tag: 'kayaking', score: 5 }, { tag: 'river', score: 3 }] }));
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await openTrip(d);
    await d.click(suggestButton(d));
    await d.waitFor(() => chips(d).length === 2, { what: 'suggestions' });
    await d.click(chipButton(d, 'kayaking', 'Add #kayaking'));
    assert.deepEqual(chips(d), ['river'], 'the accepted chip is gone');
    assert.equal(d.q('textarea').value, `${NOTE.trimEnd()}\n\n#kayaking\n`);
    assert.equal(writes.length, 0, 'accepting writes nothing by itself');
    assert.match(d.q('[data-diary-tag-suggestions]').textContent, /Added #kayaking to the editor\. Save the file to keep it\./);
    const save = d.qa('button').find((b) => b.textContent.trim() === 'Save file');
    assert.ok(save && !save.disabled, 'the file is now unsaved');
    await d.click(save);
    await d.waitFor(() => writes.length === 1, { what: 'the save' });
    assert.match(writes[0].content, /#kayaking\n$/);
    assert.equal(writes[0].version, 'v1', 'saved with the version it read');
  });
});

test('Dismiss removes the chip, leaves the text alone and writes nothing; dismissing the last one says so', async () => {
  const files = { 'Trip.md': NOTE };
  const { handler, writes } = makeHandler(files, () => ({ path: 'Trip.md', source: 'saved-text', suggestions: [{ tag: 'kayaking', score: 5 }, { tag: 'river', score: 3 }] }));
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await openTrip(d);
    await d.click(suggestButton(d));
    await d.waitFor(() => chips(d).length === 2, { what: 'suggestions' });
    await d.click(chipButton(d, 'river', 'Dismiss #river'));
    assert.deepEqual(chips(d), ['kayaking']);
    assert.equal(d.q('textarea').value, NOTE, 'the text is untouched');
    await d.click(chipButton(d, 'kayaking', 'Dismiss #kayaking'));
    assert.deepEqual(chips(d), []);
    assert.match(d.q('[data-diary-tags-empty]').textContent, /All suggestions dealt with/);
    assert.equal(writes.length, 0);
    assert.equal(d.q('textarea').value, NOTE);
  });
});

test('an empty answer is said plainly, not shown as an error', async () => {
  const files = { 'Trip.md': 'Hi' };
  const { handler } = makeHandler(files, () => ({ path: 'Trip.md', source: 'saved-text', suggestions: [] }));
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await openTrip(d);
    await d.click(suggestButton(d));
    await d.waitFor(() => d.q('[data-diary-tags-empty]'), { what: 'the empty note' });
    assert.match(d.q('[data-diary-tags-empty]').textContent, /No tag stands out in this file yet/);
    assert.equal(d.q('[data-diary-tag-suggestions] [role=alert]'), null, 'not an error');
  });
});

test('a failed answer says so in plain words, keeps the file untouched, and Suggest again retries', async () => {
  const files = { 'Trip.md': NOTE };
  const { handler, writes } = makeHandler(files, (body, n) => (n === 1
    ? json({ error: 'HTTP 502 /api/diary/tag-suggestions boom' }, 502)
    : { path: 'Trip.md', source: 'saved-text', suggestions: [{ tag: 'river', score: 3 }] }));
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await openTrip(d);
    await d.click(suggestButton(d));
    const alert = await d.waitFor(() => d.q('[data-diary-tag-suggestions] [role=alert]'), { what: 'the error' });
    assert.match(alert.textContent, /Tag suggestions could not be made right now\. Your file is untouched/);
    assert.doesNotMatch(alert.textContent, /\/api\/|HTTP \d|boom/, 'no route, code or status reaches the person');
    assert.deepEqual(chips(d), []);
    assert.equal(d.q('textarea').value, NOTE);
    assert.equal(writes.length, 0);
    await d.click(suggestButton(d));
    await d.waitFor(() => chips(d).length === 1, { what: 'the retry' });
    assert.deepEqual(chips(d), ['river']);
    assert.equal(d.q('[data-diary-tag-suggestions] [role=alert]'), null);
  });
});

test('an answer that is not a list of tags is an error, not "nothing to suggest"', async () => {
  const files = { 'Trip.md': NOTE };
  const { handler } = makeHandler(files, () => ({ unexpected: true }));
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await openTrip(d);
    await d.click(suggestButton(d));
    await d.waitFor(() => d.q('[data-diary-tag-suggestions] [role=alert]'), { what: 'the error' });
    assert.equal(d.q('[data-diary-tags-empty]'), null);
  });
});
