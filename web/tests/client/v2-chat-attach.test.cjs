'use strict';
// Parity group "Chat attachments" (docs/qa/v2-parity-matrix-2026-11-29.md C10): attach files and pictures to a chat
// message (button, drop, paste), chips with remove, classic's limits, what travels with the send, and the chips on the
// sent message. Pure rules live in src/v2/lib/chat-attach.ts; the composer and the chat hook are rendered in jsdom
// through Vite's SSR pipeline against a fetch stub, the same way as tests/client/v2-projects.test.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');

const ROOT = path.join(__dirname, '..', '..');
let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  server = await createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
});
test.after(async () => { await server.close(); });
const loaded = new Map();
const ssr = (p) => { if (!loaded.has(p)) loaded.set(p, server.ssrLoadModule(p)); return loaded.get(p); };
const lib = () => ssr('/src/v2/lib/chat-attach.ts');

const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
const project = (over = {}) => ({ id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1, ...over });

// ── pure rules ───────────────────────────────────────────────────────────────────────────────

test('limits are classic\'s: 25 MB a file, 60 MB for a PDF, an empty file says so, a big one names its size', async () => {
  const { attachIssue } = await lib();
  assert.equal(attachIssue({ name: 'a.txt', size: 10 }), null);
  assert.equal(attachIssue({ name: 'a.txt', size: 25 * 1024 * 1024 }), null);
  assert.match(attachIssue({ name: 'a.txt', size: 25 * 1024 * 1024 + 1 }), /over the 25 MB limit/);
  assert.equal(attachIssue({ name: 'a.pdf', size: 60 * 1024 * 1024 }), null);
  assert.match(attachIssue({ name: 'a.pdf', size: 61 * 1024 * 1024 }), /61 MB, over the 60 MB limit/);
  assert.match(attachIssue({ name: 'empty.txt', size: 0 }), /empty/);
});

test('pasted pictures get a name that tells two apart; real names are kept', async () => {
  const { pastedName, looksLikeImage } = await lib();
  const at = new Date(2026, 10, 29, 9, 5, 7);
  assert.equal(pastedName({ name: 'image.png', type: 'image/png' }, at), 'Pasted image 2026-11-29 09.05.07.png');
  assert.equal(pastedName({ name: '', type: 'image/jpeg' }, at), 'Pasted image 2026-11-29 09.05.07.jpg');
  assert.equal(pastedName({ name: 'receipt.png', type: 'image/png' }, at), 'receipt.png');
  assert.equal(looksLikeImage({ name: 'x.HEIC' }), true);
  assert.equal(looksLikeImage({ name: 'x', type: 'image/webp' }), true);
  assert.equal(looksLikeImage({ name: 'notes.md', type: 'text/markdown' }), false);
});

test('clipboard: files are taken, pasted text is left for the text box', async () => {
  const { clipboardFiles } = await lib();
  const file = { name: 'image.png' };
  assert.deepEqual(clipboardFiles({ items: [{ kind: 'string', getAsFile: () => null }, { kind: 'file', getAsFile: () => file }, { kind: 'file', getAsFile: () => null }] }), [file]);
  assert.deepEqual(clipboardFiles({ items: [{ kind: 'string', getAsFile: () => null }] }), []);
  assert.deepEqual(clipboardFiles(null), []);
});

test('what travels with a message: each name once, at most 12 picture ids with the newest kept, none when there are no pictures', async () => {
  const { turnOf, withAttached, withoutAttached, pictureCapNote } = await lib();
  let list = [];
  list = withAttached(list, { name: 'menu.md', path: 'F/menu.md', image: false });
  list = withAttached(list, { name: 'menu.md', path: 'F/menu.md', image: false });
  assert.equal(list.length, 1);
  assert.deepEqual(turnOf(list), { files: ['menu.md'], turnImageIds: [] });
  for (let i = 0; i < 14; i++) list = withAttached(list, { name: `p${i}.png`, path: `F/p${i}.png`, image: true, assetId: `a${i}` });
  const turn = turnOf(list);
  assert.equal(turn.turnImageIds.length, 12);
  assert.equal(turn.turnImageIds[0], 'a2');
  assert.equal(turn.turnImageIds[11], 'a13');
  assert.match(pictureCapNote(list), /newest 12 pictures/);
  assert.equal(pictureCapNote(list.slice(0, 3)), null);
  list = withoutAttached(list, 'p13.png');
  assert.equal(turnOf(list).turnImageIds.includes('a13'), false, 'removing a chip removes its picture too');
});

// ── DOM harness ──────────────────────────────────────────────────────────────────────────────

async function withDom(fn, { onRequest } = {}) {
  const { JSDOM } = require('jsdom');
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url: 'http://localhost/ui-v2.html', pretendToBeVisual: true });
  const w = dom.window;
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const saved = {};
  const domNames = Object.getOwnPropertyNames(w).filter((k) => /^(HTML|SVG)\w*Element$|^(Element|Node|Event|MouseEvent|KeyboardEvent|MutationObserver|DocumentFragment|CustomEvent|FocusEvent|DragEvent|File|FileReader|Blob|FileList|DataTransfer|ClipboardEvent)$/.test(k));
  const names = ['window', 'document', 'localStorage', 'fetch', 'Headers', 'ResizeObserver', 'IS_REACT_ACT_ENVIRONMENT', 'getComputedStyle', 'requestAnimationFrame', 'cancelAnimationFrame', 'navigator', ...domNames];
  for (const k of names) saved[k] = Object.getOwnPropertyDescriptor(global, k);
  Object.assign(global, { window: w, document: w.document, localStorage: w.localStorage, Headers: w.Headers, ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true, getComputedStyle: w.getComputedStyle.bind(w), requestAnimationFrame: (f) => setTimeout(f, 0), cancelAnimationFrame: clearTimeout });
  Object.defineProperty(global, 'navigator', { value: w.navigator, configurable: true, writable: true });
  for (const k of domNames) Object.defineProperty(global, k, { value: w[k], configurable: true, writable: true });
  const world = { projects: [project()], requests: [], contexts: {} };
  global.fetch = async (input, init = {}) => {
    const u = String(input);
    const rel = u.replace(/^https?:\/\/[^/]+/, '');
    const method = (init.method || 'GET').toUpperCase();
    const body = init.body ? JSON.parse(init.body) : undefined;
    world.requests.push({ url: rel, method, body });
    const custom = onRequest && onRequest(rel, method, body, world);
    if (custom) return custom;
    let m;
    if (rel === '/api/workspace') return json({ projects: world.projects, freeChats: [] });
    if ((m = /^\/api\/chats\/([^/]+)\/context$/.exec(rel))) {
      if (method === 'POST' && !world.contexts[m[1]]) world.contexts[m[1]] = project({ id: `ctx-${m[1]}`, name: 'Chat files' });
      return json({ project: world.contexts[m[1]] || null });
    }
    if (rel === '/api/chat') {
      const text = `data: ${JSON.stringify({ type: 'delta', text: 'Got it.' })}\n\ndata: ${JSON.stringify({ type: 'done', model: 'm' })}\n\n`;
      return new Response(text, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    if (/\/history$/.test(rel)) return json({ ok: true, revision: 'r1' });
    return json({ ok: true });
  };
  const React = require('react');
  const { createRoot } = require('react-dom/client');
  const { act } = React;
  const root = createRoot(w.document.getElementById('root'));
  const settle = (ms = 30) => act(async () => { await new Promise((r) => setTimeout(r, ms)); });
  const setValue = async (el, value) => { await act(async () => { Object.getOwnPropertyDescriptor(w.HTMLTextAreaElement.prototype, 'value').set.call(el, value); el.dispatchEvent(new w.Event('input', { bubbles: true })); }); };
  const click = (el) => act(async () => { el.dispatchEvent(new w.MouseEvent('click', { bubbles: true, cancelable: true })); });
  const q = (sel) => w.document.querySelector(sel);
  const qa = (sel) => [...w.document.querySelectorAll(sel)];
  const byText = (tag, text) => qa(tag).find((n) => n.textContent.includes(text));
  const ws = await ssr('/src/v2/data/workspace.tsx');
  const { ShellContext } = await ssr('/src/v2/shell/shell-context.tsx');
  const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
  const mount = async (el) => { await act(async () => { root.render(React.createElement(ShellContext.Provider, { value: shell }, React.createElement(ws.WorkspaceProvider, null, el))); }); };
  try {
    return await fn({ React, load: ssr, mount, settle, setValue, click, q, qa, byText, w, world, act });
  } finally {
    await act(async () => { root.unmount(); });
    for (const [k, d] of Object.entries(saved)) { if (d) Object.defineProperty(global, k, d); else delete global[k]; }
    dom.window.close();
  }
}

const file = (w, name, text = 'hello', type = 'text/plain') => new w.File([text], name, { type });
const choose = (act, input, files) => act(async () => { Object.defineProperty(input, 'files', { value: files, configurable: true }); input.dispatchEvent(new input.ownerDocument.defaultView.Event('change', { bubbles: true })); });
const fakeApi = (log, over = {}) => ({
  upload: async (id, body, progress) => {
    log.uploads.push({ id, name: body.name, base64: body.dataBase64 });
    progress({ stage: 'Sending file', stageKey: 'sending', percent: 50 });
    const picture = /\.(png|jpe?g)$/i.test(body.name);
    return { name: body.name, path: `F/${body.name}`, bytes: 5, attachment: { state: picture ? 'vision' : 'extracted', group: picture ? 'Image' : 'Text', ...(picture ? { assetId: `asset-${body.name}` } : {}) } };
  },
  ensureContext: async (chatId) => { log.contexts.push(chatId); return project({ id: `ctx-${chatId}`, name: 'Chat files' }); },
  deleteFile: async (id, p) => { log.deleted.push([id, p]); },
  ...over,
});

// A composer wired the way the chat screen wires it: the real hook, a fake upload server.
async function harness({ React, load }, { chatId = 'c1', proj = null, api, sent }) {
  const { Composer } = await load('/src/v2/components/Composer.tsx');
  const { useChatAttachments } = await load('/src/v2/data/chat-attachments.ts');
  return function Harness() {
    const attachments = useChatAttachments(chatId, proj, () => undefined, api);
    return React.createElement(Composer, { attachments, project: proj, showModel: false, onSend: (text, turn) => sent.push({ text, turn }) });
  };
}

test('attach button: the picked files are uploaded to the chat\'s own storage, become chips, and the chat\'s storage is created first', async () => {
  await withDom(async (ctx) => {
    const { React, mount, settle, act, q, qa, w } = ctx;
    const log = { uploads: [], contexts: [], deleted: [] };
    const sent = [];
    await mount(React.createElement(await harness(ctx, { api: fakeApi(log), sent })));
    await settle();
    assert.ok(q('button[aria-label="Attach files or pictures"]'), 'a real attach button');
    assert.doesNotMatch(q('form, [data-slot=card], body').textContent, /classic/i);
    await choose(act, q('input[aria-label="Choose files or pictures to attach"]'), [file(ctx.w, 'menu.md'), file(ctx.w, 'plan.png', 'png', 'image/png')]);
    await settle(80);
    assert.deepEqual(log.contexts, ['c1'], 'one storage for the chat');
    assert.deepEqual(log.uploads.map((u) => [u.id, u.name]), [['ctx-c1', 'menu.md'], ['ctx-c1', 'plan.png']]);
    assert.equal(Buffer.from(log.uploads[0].base64, 'base64').toString(), 'hello');
    const chips = qa('[aria-label="Files attached to your message"] li').map((li) => li.querySelector('.truncate')?.textContent ?? li.querySelector('img')?.getAttribute('alt'));
    assert.deepEqual(chips, ['menu.md', 'plan.png']);
    const thumb = q('[data-testid="composer-image-thumb"] img');
    assert.ok(thumb, 'attached image renders as a composer thumbnail');
    assert.match(thumb.getAttribute('src') || '', /^data:image\/png;base64,/);
    assert.match(q('body').textContent, /Saved with this chat/);
    assert.equal(q('[aria-label="Adding files"]'), null, 'progress lines go away once the files are chips');
  });
});

test('send carries the names and only the picture ids, then the composer chips clear', async () => {
  await withDom(async (ctx) => {
    const { React, mount, settle, act, q, setValue, click } = ctx;
    const log = { uploads: [], contexts: [], deleted: [] };
    const sent = [];
    await mount(React.createElement(await harness(ctx, { api: fakeApi(log), sent })));
    await choose(act, q('input[aria-label="Choose files or pictures to attach"]'), [file(ctx.w, 'menu.md'), file(ctx.w, 'plan.png', 'png', 'image/png')]);
    await settle(80);
    await setValue(q('textarea[aria-label="Message"]'), 'What is in these?');
    await click(q('button[aria-label="Send"]'));
    assert.deepEqual(sent, [{ text: 'What is in these?', turn: { files: ['menu.md', 'plan.png'], turnImageIds: ['asset-plan.png'] } }]);
    assert.equal(q('[aria-label="Files attached to your message"]'), null);
    // A second message has nothing attached.
    await setValue(q('textarea[aria-label="Message"]'), 'And now?');
    await click(q('button[aria-label="Send"]'));
    assert.equal(sent[1].turn, undefined);
  });
});

test('remove: in a free chat the stored file goes too; in a project the file stays in the project and only leaves the message', async () => {
  await withDom(async (ctx) => {
    const { React, mount, settle, act, q, qa, click } = ctx;
    const log = { uploads: [], contexts: [], deleted: [] };
    await mount(React.createElement(await harness(ctx, { api: fakeApi(log), sent: [] })));
    await choose(act, q('input[aria-label="Choose files or pictures to attach"]'), [file(ctx.w, 'menu.md'), file(ctx.w, 'plan.txt')]);
    await settle(80);
    await click(q('button[aria-label="Remove menu.md"]'));
    await settle();
    assert.deepEqual(log.deleted, [['ctx-c1', 'F/menu.md']]);
    assert.deepEqual(qa('[aria-label="Files attached to your message"] li').map((li) => li.textContent.trim()), ['plan.txt']);
  });
  await withDom(async (ctx) => {
    const { React, mount, settle, act, q, qa, click } = ctx;
    const log = { uploads: [], contexts: [], deleted: [] };
    await mount(React.createElement(await harness(ctx, { proj: project(), api: fakeApi(log), sent: [] })));
    await choose(act, q('input[aria-label="Choose files or pictures to attach"]'), [file(ctx.w, 'menu.md')]);
    await settle(80);
    assert.deepEqual(log.uploads.map((u) => u.id), ['p1'], 'a project chat saves into the project');
    assert.deepEqual(log.contexts, []);
    assert.match(q('body').textContent, /Saved in Kitchen/);
    await click(q('button[aria-label^="Leave menu.md out of this message"]'));
    await settle();
    assert.deepEqual(log.deleted, [], 'the project\'s file is not deleted');
    assert.equal(qa('[aria-label="Files attached to your message"] li').length, 0);
  });
});

test('limits and failures: a too-big file is refused with its size before anything is sent, a failed file says why and the rest still attach', async () => {
  await withDom(async (ctx) => {
    const { React, mount, settle, act, q, w } = ctx;
    const log = { uploads: [], contexts: [], deleted: [] };
    const api = fakeApi(log, { upload: async (id, body, progress) => { if (body.name === 'bad.txt') throw new Error('The reading service is away.'); return fakeApi(log).upload(id, body, progress); } });
    await mount(React.createElement(await harness(ctx, { api, sent: [] })));
    const huge = file(w, 'huge.pdf', 'x', 'application/pdf');
    Object.defineProperty(huge, 'size', { value: 61 * 1024 * 1024 });
    await choose(act, q('input[aria-label="Choose files or pictures to attach"]'), [huge, file(w, 'bad.txt'), file(w, 'ok.txt')]);
    await settle(80);
    assert.deepEqual(log.uploads.map((u) => u.name), ['ok.txt'], 'the big file never reaches the server');
    const text = q('[aria-label="Adding files"]').textContent;
    assert.match(text, /huge\.pdf is 61 MB, over the 60 MB limit/);
    assert.match(text, /The reading service is away\./);
    assert.doesNotMatch(text, /HTTP|undefined|\/api\//);
    assert.deepEqual([...document.querySelectorAll('[aria-label="Files attached to your message"] li')].map((li) => li.textContent.trim()), ['ok.txt']);
  });
});

test('a name already in the chat is saved as a numbered copy (never over the original) and the chip shows the stored name', async () => {
  await withDom(async (ctx) => {
    const { React, mount, settle, act, q, qa } = ctx;
    const log = { uploads: [], contexts: [], deleted: [] };
    await mount(React.createElement(await harness(ctx, { proj: project({ files: [{ name: 'menu.md' }] }), api: fakeApi(log), sent: [] })));
    await choose(act, q('input[aria-label="Choose files or pictures to attach"]'), [file(ctx.w, 'menu.md')]);
    await settle(80);
    assert.deepEqual(log.uploads.map((u) => u.name), ['menu (2).md']);
    assert.deepEqual(qa('[aria-label="Files attached to your message"] li').map((li) => li.textContent.trim()), ['menu (2).md']);
  });
});

test('paste: a copied picture is attached under a readable name; pasted text still goes into the box', async () => {
  await withDom(async (ctx) => {
    const { React, mount, settle, act, q, qa, w } = ctx;
    const log = { uploads: [], contexts: [], deleted: [] };
    await mount(React.createElement(await harness(ctx, { api: fakeApi(log), sent: [] })));
    const paste = (items) => act(async () => {
      const e = new w.Event('paste', { bubbles: true, cancelable: true });
      e.clipboardData = { items };
      q('textarea[aria-label="Message"]').dispatchEvent(e);
      return e;
    });
    const image = file(w, 'image.png', 'png', 'image/png');
    await paste([{ kind: 'file', getAsFile: () => image }]);
    await settle(80);
    assert.match(log.uploads[0].name, /^Pasted image \d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d\.png$/);
    assert.equal(qa('[aria-label="Files attached to your message"] li').length, 1);
    // Text on the clipboard: nothing is attached and the paste is not cancelled.
    let cancelled = false;
    await act(async () => {
      const e = new w.Event('paste', { bubbles: true, cancelable: true });
      e.clipboardData = { items: [{ kind: 'string', getAsFile: () => null }] };
      q('textarea[aria-label="Message"]').dispatchEvent(e);
      cancelled = e.defaultPrevented;
    });
    assert.equal(cancelled, false);
    assert.equal(log.uploads.length, 1);
  });
});

test('drop: files dropped on the pane attach through the same path; a dragged link or text is ignored; nothing attaches while a reply streams', async () => {
  await withDom(async (ctx) => {
    const { React, load, mount, settle, act, q, w } = ctx;
    const { useFileDrop } = await load('/src/v2/data/chat-attachments.ts');
    const got = [];
    let disabled = false;
    function Pane() { const d = useFileDrop((files) => got.push(files.map((f) => f.name)), disabled); return React.createElement('div', { id: 'pane', 'data-over': d.over ? 'yes' : 'no', ...d.dropProps }); }
    await mount(React.createElement(Pane));
    const fire = (type, types, files = []) => act(async () => {
      const e = new w.Event(type, { bubbles: true, cancelable: true });
      e.dataTransfer = { types, files, dropEffect: 'none' };
      q('#pane').dispatchEvent(e);
      return e;
    });
    await fire('dragenter', ['Files']);
    assert.equal(q('#pane').dataset.over, 'yes');
    await fire('drop', ['Files'], [file(w, 'a.txt')]);
    assert.equal(q('#pane').dataset.over, 'no');
    assert.deepEqual(got, [['a.txt']]);
    await fire('drop', ['text/uri-list'], []);
    assert.equal(got.length, 1, 'a dragged link is left to the browser');
    disabled = true;
    await mount(React.createElement(Pane));
    await fire('drop', ['Files'], [file(w, 'b.txt')]);
    assert.equal(got.length, 1);
  });
});

test('the chat send: names and picture ids go with the message, the request names the pictures, Retry sends them again', async () => {
  await withDom(async (ctx) => {
    const { React, load, mount, settle, act, w, world } = ctx;
    const { useChat } = await load('/src/v2/data/use-chat.ts');
    let chat;
    function Probe() { chat = useChat('c9', null, false, null); return null; }
    await mount(React.createElement(Probe));
    await act(async () => { await chat.send('Look at this', undefined, { files: ['plan.png', 'menu.md'], turnImageIds: ['asset-plan.png'] }); });
    await settle(60);
    const body = world.requests.filter((r) => r.url === '/api/chat').at(-1).body;
    assert.deepEqual(body.turnImageIds, ['asset-plan.png']);
    assert.equal(body.message, 'Look at this');
    const user = chat.messages[0];
    assert.deepEqual(user.files, ['plan.png', 'menu.md']);
    assert.deepEqual(user.turnImageIds, ['asset-plan.png']);
    // Regenerate re-runs the same turn with the same attachments.
    await act(async () => { chat.regenerate(chat.messages[1].id); });
    await settle(60);
    const again = world.requests.filter((r) => r.url === '/api/chat').at(-1).body;
    assert.deepEqual(again.turnImageIds, ['asset-plan.png']);
    assert.deepEqual(chat.messages.find((m) => m.role === 'user').files, ['plan.png', 'menu.md']);
    // A plain message sends an empty list, as classic does.
    await act(async () => { await chat.send('thanks'); });
    await settle(60);
    assert.deepEqual(world.requests.filter((r) => r.url === '/api/chat').at(-1).body.turnImageIds, []);
  });
});

test('sent messages show their files as chips; the chat screen wires attach, drop and the unfinished switch keeps nothing dead', async () => {
  await withDom(async (ctx) => {
    const { React, load, mount, q, qa } = ctx;
    const { AttachmentChips } = await load('/src/v2/components/AttachmentChips.tsx');
    await mount(React.createElement(AttachmentChips, { names: ['menu.md', 'plan.png'], label: 'Files attached to this message' }));
    assert.deepEqual(qa('[aria-label="Files attached to this message"] li').map((li) => li.textContent.trim()), ['menu.md', 'plan.png']);
    assert.equal(q('[aria-label="Files attached to this message"] button'), null, 'a sent message has no remove buttons');
  });
  const chat = fs.readFileSync(path.join(ROOT, 'src/v2/surfaces/Chat.tsx'), 'utf8');
  assert.match(chat, /useChatAttachments\(chatId, attachProject, refresh, undefined, \{ userId: user\.id, unsent: /);
  assert.equal((chat.match(/attachments=\{attachments\}/g) || []).length, 2, 'both composers (home and open chat) attach');
  assert.match(chat, /<AttachmentChips names=\{m\.files \?\? \[\]\}/);
  assert.match(chat, /\{\.\.\.\(missing \? \{\} : drop\.dropProps\)\}/);
  const composer = fs.readFileSync(path.join(ROOT, 'src/v2/components/Composer.tsx'), 'utf8');
  assert.doesNotMatch(composer, /Attach files in the classic/);
  assert.match(composer, /chat\.composer\.attach/);
});

test('imagePreviewDataUrl builds safe raster data URIs and ComposerChips renders an image thumbnail with remove button', async () => {
  await withDom(async (ctx) => {
    const { React, load, mount, q, qa, click } = ctx;
    const attach = await load('/src/v2/lib/chat-attach.ts');
    const { ComposerChips } = await load('/src/v2/components/AttachmentChips.tsx');

    assert.equal(
      attach.imagePreviewDataUrl({ name: 'red.png', type: 'image/png' }, 'iVBORw0KGgo='),
      'data:image/png;base64,iVBORw0KGgo='
    );
    assert.equal(
      attach.imagePreviewDataUrl({ name: 'photo.jpg', type: '' }, '/9j/4AAQ'),
      'data:image/jpeg;base64,/9j/4AAQ'
    );
    assert.equal(attach.imagePreviewDataUrl({ name: 'icon.svg', type: 'image/svg+xml' }, 'PHN2Zz4='), undefined);
    assert.equal(attach.imagePreviewDataUrl({ name: 'data.csv', type: 'text/csv' }, 'YSxi'), undefined);
    assert.equal(attach.imagePreviewDataUrl({ name: 'empty.png', type: 'image/png' }, ''), undefined);
    // Oversized photos without canvas support never dump multi-megabyte raw base64 into the DOM.
    assert.equal(await attach.createImageThumbnailDataUrl({ name: 'huge.jpg', type: 'image/jpeg' }, 'A'.repeat(attach.RAW_PREVIEW_MAX_BASE64 + 1)), undefined);
    assert.equal(await attach.createImageThumbnailDataUrl({ name: 'small.png', type: 'image/png' }, 'iVBORw0KGgo='), 'data:image/png;base64,iVBORw0KGgo=');

    const removed = [];
    const previewUrl = attach.imagePreviewDataUrl({ name: 'red.png', type: 'image/png' }, 'iVBORw0KGgo=');
    await mount(React.createElement(ComposerChips, {
      items: [
        { name: 'red.png', path: 'red.png', image: true, assetId: 'a1', previewUrl },
        { name: 'notes.csv', path: 'notes.csv', image: false },
      ],
      inProject: false,
      onRemove: (name) => removed.push(name),
    }));
    const thumb = q('[data-testid="composer-image-thumb"] img');
    assert.ok(thumb, 'image attachment renders a thumbnail <img>');
    assert.equal(thumb.getAttribute('src'), previewUrl);
    assert.equal(thumb.getAttribute('alt'), 'red.png');
    assert.equal(qa('li').length, 2, 'image thumbnail + non-image pill both render');
    await click(q('[data-testid="composer-image-thumb"] button'));
    assert.deepEqual(removed, ['red.png']);
  });
});
