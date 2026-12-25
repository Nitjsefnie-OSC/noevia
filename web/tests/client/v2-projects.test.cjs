'use strict';
// Parity group "Projects" (docs/qa/v2-parity-matrix-2026-11-29.md D1, D3 to D7): edit instructions, memory, archive and
// restore, files (add, drag and drop, delete) and folder import, all inside v2. Pure rules live in
// src/v2/lib/projects-model.ts; the cards are rendered in jsdom through Vite's SSR pipeline against a small in-memory
// server (fetch stub) so what is saved is what the next read returns.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { configure, together } = require('../../qa/project-was.cjs');

const ROOT = path.join(__dirname, '..', '..');

let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  server = await createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
});
test.after(async () => { await server.close(); });
const loaded = new Map();
const ssr = (p) => { if (!loaded.has(p)) loaded.set(p, server.ssrLoadModule(p)); return loaded.get(p); };
const model = () => ssr('/src/v2/lib/projects-model.ts');

const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
const project = (over = {}) => ({ id: 'p1', name: 'Kitchen', goal: 'Meal plans', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1, ...over });

// ── DOM harness: jsdom globals, a fetch stub backed by one in-memory workspace ─────────────────────

async function withDom(fn, { projects = [project()], onRequest } = {}) {
  const { JSDOM } = require('jsdom');
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url: 'http://localhost/ui-v2.html', pretendToBeVisual: true });
  const w = dom.window;
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const saved = {};
  const domNames = Object.getOwnPropertyNames(w).filter((k) => /^(HTML|SVG)\w*Element$|^(Element|Node|Event|MouseEvent|KeyboardEvent|MutationObserver|DocumentFragment|CustomEvent|FocusEvent|DragEvent|File|FileReader|Blob|FileList|DataTransfer)$/.test(k));
  const names = ['window', 'document', 'localStorage', 'fetch', 'Headers', 'ResizeObserver', 'IS_REACT_ACT_ENVIRONMENT', 'getComputedStyle', 'requestAnimationFrame', 'cancelAnimationFrame', ...domNames];
  for (const k of names) saved[k] = Object.getOwnPropertyDescriptor(global, k);
  Object.assign(global, { window: w, document: w.document, localStorage: w.localStorage, Headers: w.Headers, ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, IS_REACT_ACT_ENVIRONMENT: true, getComputedStyle: w.getComputedStyle.bind(w), requestAnimationFrame: (f) => setTimeout(f, 0), cancelAnimationFrame: clearTimeout });
  for (const k of domNames) Object.defineProperty(global, k, { value: w[k], configurable: true, writable: true });
  const world = { projects: projects.map((p) => ({ ...p })), requests: [], failNext: new Set() };
  (await ssr('/src/shared/project-drafts.ts')).forgetPageDrafts();
  global.fetch = async (input, init = {}) => {
    const u = String(input);
    const method = (init.method || 'GET').toUpperCase();
    const body = init.body ? JSON.parse(init.body) : undefined;
    world.requests.push({ url: u, method, body });
    const custom = onRequest && onRequest(u, method, body, world);
    if (custom) return custom;
    const key = `${method} ${u.replace(/^https?:\/\/[^/]+/, '')}`;
    for (const f of world.failNext) if (key.includes(f)) { world.failNext.delete(f); return json({ error: 'Could not do that right now.' }, 500); }
    const rel = u.replace(/^https?:\/\/[^/]+/, '');
    let m;
    if (rel === '/api/workspace') return json({ projects: world.projects, freeChats: [] });
    if ((m = /^\/api\/projects\/([^/]+)\/config$/.exec(rel))) {
      const [status, said] = configure(world.projects.find((x) => x.id === m[1]), body); return json(said, status);
    }
    if ((m = /^\/api\/projects\/([^/]+)\/files$/.exec(rel)) && method === 'DELETE') {
      const p = world.projects.find((x) => x.id === m[1]); p.files = p.files.filter((f) => f.name !== body.path); return json({ ok: true });
    }
    if ((m = /^\/api\/projects\/([^/]+)\/assets\/([^/]+)$/.exec(rel)) && method === 'DELETE') {
      const p = world.projects.find((x) => x.id === m[1]); p.assets = (p.assets || []).filter((a) => a.id !== m[2]); return json({ ok: true });
    }
    return json({ error: 'not found' }, 404);
  };
  const React = require('react');
  const { createRoot } = require('react-dom/client');
  const { act } = React;
  const root = createRoot(w.document.getElementById('root'));
  const mount = async (el) => { await act(async () => { root.render(el); }); };
  const settle = (ms = 30) => act(async () => { await new Promise((r) => setTimeout(r, ms)); });
  const setValue = async (el, value) => {
    await act(async () => {
      const proto = el instanceof w.HTMLTextAreaElement ? w.HTMLTextAreaElement.prototype : w.HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, value);
      el.dispatchEvent(new w.Event('input', { bubbles: true }));
    });
  };
  const click = (el) => act(async () => { el.dispatchEvent(new w.MouseEvent('click', { bubbles: true, cancelable: true })); });
  // Radix opens a menu on Enter and switches a tab on mouse-down; jsdom has no pointer events to send.
  const key = (el, k) => act(async () => { el.dispatchEvent(new w.KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })); });
  const press = (el) => act(async () => { el.dispatchEvent(new w.MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 })); el.dispatchEvent(new w.MouseEvent('mouseup', { bubbles: true, button: 0 })); el.dispatchEvent(new w.MouseEvent('click', { bubbles: true })); });
  const q = (sel) => w.document.querySelector(sel);
  const qa = (sel) => [...w.document.querySelectorAll(sel)];
  const byText = (tag, text) => qa(tag).find((n) => n.textContent.includes(text));
  const ws = await ssr('/src/v2/data/workspace.tsx');
  const { ShellContext } = await ssr('/src/v2/shell/shell-context.tsx');
  const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
  const wrap = (el) => React.createElement(ShellContext.Provider, { value: shell }, React.createElement(ws.WorkspaceProvider, null, el));
  // A card shown the way the screen shows it: from the workspace list, so a save is visible only once it is read back.
  const live = (Card, id = 'p1', extra = {}) => function Live() { const { projects } = ws.useWorkspace(); const p = projects.find((x) => x.id === id); return p ? React.createElement(Card, { project: p, ...extra }) : null; };
  try {
    return await fn({ React, load: ssr, mount: (el) => mount(wrap(el)), live, settle, setValue, click, key, press, q, qa, byText, w, world, act });
  } finally {
    await act(async () => { root.unmount(); });
    for (const [k, d] of Object.entries(saved)) { if (d) Object.defineProperty(global, k, d); else delete global[k]; }
    dom.window.close();
  }
}

// ── 1. Edit instructions ─────────────────────────────────────────────────────────────────────

test('dirty check: trailing spaces and line endings do not count as a change', async () => {
  const { isDirty } = await model();
  assert.equal(isDirty('Be brief.', 'Be brief.'), false);
  assert.equal(isDirty('Be brief.', 'Be brief.\n'), false);
  assert.equal(isDirty('a\nb', 'a\r\nb'), false);
  assert.equal(isDirty(undefined, ''), false);
  assert.equal(isDirty('Be brief.', 'Be very brief.'), true);
  assert.equal(isDirty('', 'x'), true);
});

test('instructions: editable, Save is off until something changes, save sends the text and the screen reads it back', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    const box = q('textarea[aria-label="Project instructions"]');
    assert.ok(box, 'a text box, not read-only text');
    assert.equal(box.readOnly, false);
    assert.doesNotMatch(q('[data-slot=card]').textContent, /classic/i);
    const save = byText('button', 'Save instructions');
    assert.equal(save.disabled, true, 'nothing to save yet');
    await setValue(box, 'Answer briefly.');
    assert.match(q('[role=status]').textContent, /not saved yet/);
    assert.equal(byText('button', 'Save instructions').disabled, false);
    await click(byText('button', 'Save instructions'));
    await settle();
    const post = world.requests.find((r) => r.method === 'POST' && r.url.endsWith('/api/projects/p1/config'));
    assert.deepEqual(post.body, { instructions: 'Answer briefly.', was: { instructions: '' } });
    assert.equal(world.projects[0].instructions, 'Answer briefly.');
    assert.equal(q('textarea[aria-label="Project instructions"]').value, 'Answer briefly.');
    assert.equal(q('[role=status]').textContent, 'Saved.');
    assert.equal(byText('button', 'Save instructions').disabled, true, 'saved: nothing left to save');
  });
});

test('instructions: a failed save keeps the typed text, says so in plain words, and can be tried again', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'Always show commands.');
    world.failNext.add('/config');
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.match(q('[role=alert]').textContent, /Could not do that right now|Could not save the instructions/);
    assert.doesNotMatch(q('[role=alert]').textContent, /\/api\/|HTTP \d|500/);
    assert.equal(q('textarea').value, 'Always show commands.', 'the text is not lost');
    assert.equal(world.projects[0].instructions, '', 'nothing was saved');
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.equal(world.projects[0].instructions, 'Always show commands.');
    assert.equal(!!q('[role=alert]'), false);
  });
});

const onPhone = (w) => { w.matchMedia = (query) => ({ matches: /max-width: 767px/.test(query), addEventListener() {}, removeEventListener() {} }); };
const instrRow = (q) => q('[data-project-instructions] button[aria-expanded]');

test('instructions on a phone: one row while there are none; it opens in place, and Save is there only with a change', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world, w }) => {
    onPhone(w);
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.equal(!!q('textarea'), false, 'no empty box');
    assert.equal(instrRow(q).textContent, 'InstructionsNone yet');
    assert.equal(instrRow(q).getAttribute('aria-expanded'), 'false');
    await click(instrRow(q));
    assert.equal(instrRow(q).getAttribute('aria-expanded'), 'true');
    assert.ok(q('textarea[aria-label="Project instructions"]').closest(`[id="${instrRow(q).getAttribute('aria-controls')}"]`), 'the row names what it opened');
    assert.equal(!!byText('button', 'Save instructions'), false, 'nothing to save, no Save');
    await setValue(q('textarea'), 'Answer briefly.');
    byText('button', 'Save instructions').focus();
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.equal(world.projects[0].instructions, 'Answer briefly.');
    assert.equal(q('[role=status]').textContent, 'Saved.');
    assert.equal(!!byText('button', 'Save instructions'), false);
    assert.equal(w.document.activeElement, instrRow(q), 'the focus is not dropped with the button');
    await click(instrRow(q));
    assert.equal(q('[data-instructions-preview]').textContent, 'Answer briefly.');
  });
});

test('instructions on a phone: closing the row, or taking the card down, keeps what was typed until it is saved or discarded', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world, w }) => {
    onPhone(w);
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await click(instrRow(q));
    await setValue(q('textarea'), 'Half typed');
    await click(instrRow(q));
    assert.equal(!!q('textarea'), false);
    assert.match(instrRow(q).textContent, /Half typed.*not saved yet/);
    await mount(React.createElement('p', null, 'another tab'));
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.equal(q('textarea').value, 'Half typed', 'back, and open where it was left');
    assert.equal(world.requests.filter((r) => r.method === 'POST').length, 0, 'nothing was saved on its own');
    await click(byText('button', 'Discard'));
    assert.equal(q('textarea').value, '');
    await mount(React.createElement('p', null, 'another tab'));
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.equal(instrRow(q).textContent, 'InstructionsNone yet', 'discarded words do not come back');
  });
});

const choice = (q) => q('[data-instructions-changed]');
const configs = (world) => world.requests.filter((r) => r.method === 'POST' && r.url.endsWith('/config'));

test('instructions: unsaved words come back beside newer instructions from another device, and only a choice goes on', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world, w }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].instructions = 'Old text';
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'Mine');
    assert.equal(!!choice(q), false, 'nothing changed elsewhere yet');
    await mount(React.createElement('p', null, 'another page'));
    world.projects[0].instructions = 'From the other device';
    w.dispatchEvent(new w.Event('noevia:workspace-changed'));
    await settle();
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.equal(q('textarea').value, 'Mine');
    assert.match(choice(q).textContent, /changed somewhere else since you started.*From the other device/);
    assert.equal(!!byText('button', 'Save instructions'), false, 'no way past the question');
    await click(byText('button', 'Use the new text'));
    assert.equal(q('textarea').value, 'From the other device');
    assert.equal(!!choice(q), false);
    assert.equal(configs(world).length, 0, 'nothing was written over');
  });
});

test('instructions: newer text from another device this page has not read yet is not written over, and "Keep mine" then saves', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].instructions = 'Old text';
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'Mine');
    world.projects[0].instructions = '';
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.equal(world.projects[0].instructions, '', 'nothing was written over');
    assert.match(choice(q).textContent, /removed somewhere else since you started/);
    await click(byText('button', 'Keep mine'));
    assert.equal(!!choice(q), false);
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.deepEqual(configs(world).map((r) => r.body), [{ instructions: 'Mine', was: { instructions: 'Old text' } }, { instructions: 'Mine', was: { instructions: '' } }]);
    assert.equal(world.projects[0].instructions, 'Mine');
    assert.equal(q('[role=status]').textContent, 'Saved.');
  });
});

test('instructions: typing on while the save is under way is not taken for a change from elsewhere', async () => {
  let answer;
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'One');
    await click(byText('button', 'Save instructions'));
    await settle();
    await setValue(q('textarea'), 'One and two');
    world.projects[0].instructions = 'One';
    answer(json({ ok: true }));
    await settle();
    assert.equal(!!choice(q), false);
    assert.equal(q('textarea').value, 'One and two');
    assert.equal(byText('button', 'Save instructions').disabled, false);
    await click(byText('button', 'Discard'));
  }, { onRequest: (u, method) => (method === 'POST' && u.endsWith('/config') ? new Promise((r) => { answer = r; }) : undefined) });
});

/** Holds the answer to every config save until the test gives it. */
const held = () => {
  const h = { answer: null };
  h.onRequest = (u, method) => (method === 'POST' && u.endsWith('/config') ? new Promise((done) => { h.answer = done; }) : undefined);
  return h;
};

test('instructions: his own save is never called a change from elsewhere, also when he types on, leaves and comes back', async () => {
  for (const back of ['after the answer', 'before the answer']) {
    const save = held();
    await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
      const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
      world.projects[0].instructions = 'Old text';
      const here = () => mount(React.createElement(live(InstructionsCard)));
      const arrives = async () => { world.projects[0].instructions = 'One'; save.answer(json({ ok: true })); await settle(); };
      await here();
      await settle();
      await setValue(q('textarea'), 'One');
      await click(byText('button', 'Save instructions'));
      await settle();
      if (back === 'after the answer') await setValue(q('textarea'), 'One and two');
      await mount(React.createElement('p', null, 'another page'));
      if (back === 'after the answer') await arrives();
      await here();
      await settle();
      if (back === 'before the answer') { await setValue(q('textarea'), 'One and two'); await arrives(); }
      assert.equal(!!choice(q), false, back);
      assert.equal(q('textarea').value, 'One and two', back);
      assert.equal(byText('button', 'Save instructions').disabled, false, back);
      await click(byText('button', 'Discard'));
      assert.equal(q('textarea').value, 'One', back);
    }, { onRequest: save.onRequest });
  }
});

test('instructions: saved here, then the old text is put back on another device: the card shows the old text', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world, w }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].instructions = 'Old text';
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'New text');
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.equal(q('[role=status]').textContent, 'Saved.');
    world.projects[0].instructions = 'Old text';
    w.dispatchEvent(new w.Event('noevia:workspace-changed'));
    await settle();
    assert.equal(q('textarea').value, 'Old text');
  });
});

test('instructions: the box ends where the server does', async () => {
  const fs = require('node:fs');
  const rust = fs.readFileSync(path.join(ROOT, '..', 'rs', 'crates', 'server-projects', 'src', 'config.rs'), 'utf8');
  const kept = Number(/const INSTRUCTIONS_MAX: usize = (\d+);/.exec(rust)[1]);
  await withDom(async ({ React, load, mount, live, settle, q }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.equal(q('textarea').maxLength, kept);
  });
});

test('instructions: a save that fails after he left and came back is said on the card in front of him', async () => {
  const save = held();
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'Mine');
    await click(byText('button', 'Save instructions'));
    await settle();
    await mount(React.createElement('p', null, 'another page'));
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.equal(!!q('[role=alert]'), false);
    save.answer(json({ error: 'HTTP 500 /api/x' }, 500));
    await settle();
    assert.match(q('[role=alert]')?.textContent ?? '', /Could not save the instructions/);
    assert.equal(q('textarea').value, 'Mine');
    await click(byText('button', 'Discard'));
    assert.equal(!!q('[role=alert]'), false);
  }, { onRequest: save.onRequest });
});

test('instructions: when Save finds newer text and the page cannot be read again, the question is asked all the same', async () => {
  let checking = false;
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].instructions = 'Old text';
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'Mine');
    world.projects[0].instructions = 'From the other device';
    checking = true;
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.equal(world.projects[0].instructions, 'From the other device', 'nothing was written over');
    assert.match(choice(q)?.textContent ?? '', /changed somewhere else.*From the other device/);
    checking = false;
    await click(byText('button', 'Use the new text'));
    assert.equal(q('textarea').value, 'From the other device');
  }, { onRequest: (u, method) => {
    if (checking && method === 'GET' && u.endsWith('/api/workspace')) return json({ error: 'HTTP 500' }, 500);
    return undefined;
  } });
});

test('instructions: a save whose answer never came was his own; saving more words after it asks nothing', async () => {
  let lose = true;
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].instructions = 'Old text';
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'One');
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.match(q('[role=alert]')?.textContent ?? '', /./, 'it could not know');
    await setValue(q('textarea'), 'One and two');
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.equal(!!choice(q), false);
    assert.equal(world.projects[0].instructions, 'One and two');
    assert.equal(q('[role=status]').textContent, 'Saved.');
  }, { onRequest: (u, method, body, world) => {
    if (!lose || method !== 'POST' || !u.endsWith('/config')) return undefined;
    lose = false;
    world.projects[0].instructions = body.instructions;
    return Promise.reject(new TypeError('Failed to fetch'));
  } });
});

test('instructions: another device changed only what nobody can see (spaces at the end, line endings): Save saves, once more and without a question', async () => {
  for (const seen of ['Be brief.\nNo nuts.  \n', 'Be brief.\r\nNo nuts.']) {
    await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
      const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
      world.projects[0].instructions = 'Be brief.\nNo nuts.';
      await mount(React.createElement(live(InstructionsCard)));
      await settle();
      await setValue(q('textarea'), 'Be brief.\nNo nuts, no fish.');
      world.projects[0].instructions = seen;
      await click(byText('button', 'Save instructions'));
      await settle();
      assert.equal(!!choice(q), false);
      assert.equal(world.projects[0].instructions, 'Be brief.\nNo nuts, no fish.');
      assert.equal(q('[role=status]').textContent, 'Saved.');
      assert.deepEqual(configs(world).map((r) => r.body.was.instructions), ['Be brief.\nNo nuts.', seen]);
    });
  }
});

test('instructions: another 409 is a failure like any other, not a change from elsewhere', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await setValue(q('textarea'), 'Mine');
    await click(byText('button', 'Save instructions'));
    await settle();
    assert.equal(!!choice(q), false);
    assert.equal(!!q('[role=alert]'), true);
    assert.equal(q('textarea').value, 'Mine');
    await click(byText('button', 'Discard'));
  }, { onRequest: (u, method) => (method === 'POST' && u.endsWith('/config') ? json({ error: 'busy' }, 409) : undefined) });
});

test('instructions on a phone: a save that fails after the row was closed is said on the closed row, and still when the page is opened again', async () => {
  let answer;
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, w }) => {
    onPhone(w);
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    await click(instrRow(q));
    await setValue(q('textarea'), 'Half an hour at most');
    await click(byText('button', 'Save instructions'));
    await settle();
    await click(instrRow(q));
    assert.equal(!!q('[role=alert]'), false);
    answer(json({ error: 'HTTP 500 /api/x' }, 500));
    await settle();
    assert.equal(!!q('textarea'), false, 'still closed');
    assert.match(q('[role=alert]').textContent, /Could not save the instructions/);
    // The same with the page left before the answer comes.
    await click(instrRow(q));
    await click(byText('button', 'Save instructions'));
    await settle();
    await mount(React.createElement('p', null, 'another page'));
    answer(json({ error: 'HTTP 500 /api/x' }, 500));
    await settle();
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.match(q('[role=alert]').textContent, /Could not save the instructions/);
    assert.equal(q('textarea').value, 'Half an hour at most');
    await click(byText('button', 'Discard'));
  }, { onRequest: (u, method) => (method === 'POST' && u.endsWith('/config') ? new Promise((r) => { answer = r; }) : undefined) });
});

test('instructions: Discard puts the saved text back; an outside change shows unless there is unsaved typing', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world, w }) => {
    const { InstructionsCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].instructions = 'Saved text';
    await mount(React.createElement(live(InstructionsCard)));
    await settle();
    assert.equal(q('textarea').value, 'Saved text');
    await setValue(q('textarea'), 'Half typed');
    await click(byText('button', 'Discard'));
    assert.equal(q('textarea').value, 'Saved text');
    assert.equal(!!byText('button', 'Discard'), false, 'Discard only appears with changes');
    // Another tab changes it: with no unsaved typing the box follows.
    world.projects[0].instructions = 'Changed elsewhere';
    w.dispatchEvent(new w.Event('noevia:workspace-changed'));
    await settle();
    assert.equal(q('textarea').value, 'Changed elsewhere');
    // With unsaved typing the box is left alone.
    await setValue(q('textarea'), 'Mine');
    world.projects[0].instructions = 'Changed again';
    w.dispatchEvent(new w.Event('noevia:workspace-changed'));
    await settle();
    assert.equal(q('textarea').value, 'Mine');
  });
});

// ── 2. Memory ────────────────────────────────────────────────────────────────────────────────

test('memory text: one fact per line, blank lines and padding dropped, forgetting one keeps the rest in order', async () => {
  const { parseMemory, memoryText, memoryWithout } = await model();
  assert.deepEqual(parseMemory('  Likes tea \n\n\r\nNo nuts\n'), ['Likes tea', 'No nuts']);
  assert.deepEqual(parseMemory(''), []);
  assert.equal(memoryText(['a', 'b']), 'a\nb');
  assert.equal(memoryText(undefined), '');
  assert.deepEqual(memoryWithout(['a', 'b', 'c'], 1), ['a', 'c']);
  assert.deepEqual(memoryWithout(undefined, 0), []);
});

test('memory: facts are listed, editable as text, forgotten one at a time behind a confirm, or all at once', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, qa, byText, world }) => {
    const { MemoryCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].memories = ['Prefers short answers', 'Allergic to nuts', 'Cooks for four'];
    await mount(React.createElement(live(MemoryCard)));
    await settle();
    assert.match(q('[data-slot=card]').textContent, /Only you/);
    assert.match(q('[data-slot=card]').textContent, /Allergic to nuts/);
    // Forget one: a confirm first, and cancelling changes nothing.
    await click(q('button[aria-label="Forget: Allergic to nuts"]'));
    assert.match(q('[role=alertdialog]').textContent, /Allergic to nuts.*removed from the memory/);
    await click(byText('button', 'Keep it'));
    assert.equal(world.projects[0].memories.length, 3);
    await click(q('button[aria-label="Forget: Allergic to nuts"]'));
    await click(byText('[role=alertdialog] button', 'Forget'));
    await settle();
    assert.deepEqual(world.projects[0].memories, ['Prefers short answers', 'Cooks for four']);
    assert.equal(!!q('button[aria-label="Forget: Allergic to nuts"]'), false);
    // Edit as text: fix a fact and add one.
    await click(q('button[aria-label="Edit memory"]'));
    const box = q('textarea[aria-label^="Project memory"]');
    assert.equal(box.value, 'Prefers short answers\nCooks for four');
    assert.equal(byText('button', 'Save memory').disabled, true);
    await setValue(box, 'Prefers short answers\nCooks for five\n\nVegetarian on Fridays');
    await click(byText('button', 'Save memory'));
    await settle();
    assert.deepEqual(world.projects[0].memories, ['Prefers short answers', 'Cooks for five', 'Vegetarian on Fridays']);
    assert.equal(!!q('textarea'), false, 'back to the list');
    // Forget everything.
    await click(byText('button', 'Forget everything'));
    assert.match(q('[role=alertdialog]').textContent, /3 facts/);
    await click(byText('[role=alertdialog] button', 'Forget everything'));
    await settle();
    assert.deepEqual(world.projects[0].memories, []);
    // Only he writes here, so the card promises nothing else.
    assert.match(q('[data-slot=card]').textContent, /Nothing remembered yet\. Add what the assistant should know\./);
    assert.equal(qa('button[aria-label^="Forget"]').length, 0);
  });
});

test('memory: a failed save says so in plain words and keeps the edit open', async () => {
  await withDom(async ({ React, load, mount, live, settle, setValue, click, q, byText, world }) => {
    const { MemoryCard } = await load('/src/v2/surfaces/ProjectCards.tsx');
    world.projects[0].memories = ['One'];
    await mount(React.createElement(live(MemoryCard)));
    await settle();
    await click(q('button[aria-label="Edit memory"]'));
    await setValue(q('textarea'), 'One\nTwo');
    world.failNext.add('/config');
    await click(byText('button', 'Save memory'));
    await settle();
    assert.match(q('[role=alert]').textContent, /Could not/);
    assert.equal(q('textarea').value, 'One\nTwo');
    assert.deepEqual(world.projects[0].memories, ['One']);
  });
});

test('memory: the made-up server puts two lists together as the real one does', () => {
  const { cases } = require('../../../rs/contracts/project-memory/together.v1.json');
  for (const c of cases) assert.deepEqual(together(c.was, c.mine, c.now), c.then, c.name);
});

/** The card with three facts, opened for editing when `edit` is there. */
const memoryCard = async (d, edit) => {
  const { MemoryCard } = await d.load('/src/v2/surfaces/ProjectCards.tsx');
  d.world.projects[0].memories = ['One', 'Two', 'Three'];
  await d.mount(d.React.createElement(d.live(MemoryCard)));
  await d.settle();
  if (edit) { await d.click(d.q('button[aria-label="Edit memory"]')); await d.setValue(d.q('textarea'), edit); }
};
const asks = (q) => q('[data-memory-changed]');

test('memory: a line that came from elsewhere meanwhile stays, and nobody is asked', async () => {
  await withDom(async (d) => {
    await memoryCard(d, 'One\nTwo and a half\nThree\nMine');
    d.world.projects[0].memories = ['One', 'Two', 'Three', 'From elsewhere'];
    await d.click(d.byText('button', 'Save memory'));
    await d.settle();
    assert.deepEqual(d.world.projects[0].memories, ['One', 'Two and a half', 'Three', 'Mine', 'From elsewhere']);
    assert.equal(!!d.q('textarea') || !!asks(d.q), false);
    assert.match(d.q('[data-slot=card]').textContent, /From elsewhere/, 'and he sees it');
  });
});

test('memory: the same line changed on both sides asks; the new text can be taken, or his kept and saved', async () => {
  for (const pick of ['Use the new text', 'Keep mine']) {
    await withDom(async (d) => {
      await memoryCard(d, 'One\nTwo, mine\nThree');
      d.world.projects[0].memories = ['One', 'Two, theirs', 'Three'];
      await d.click(d.byText('button', 'Save memory'));
      await d.settle();
      assert.match(asks(d.q).textContent, /changed somewhere else since you started, so nothing was saved yet.*Two, theirs/s);
      assert.deepEqual(d.world.projects[0].memories, ['One', 'Two, theirs', 'Three']);
      assert.equal(d.q('textarea').value, 'One\nTwo, mine\nThree', 'his words are still there');
      assert.equal(!!d.byText('button', 'Save memory'), false, 'no way past the question');
      await d.click(d.byText('button', pick));
      assert.equal(!!asks(d.q), false);
      if (pick === 'Use the new text') { assert.equal(d.q('textarea').value, 'One\nTwo, theirs\nThree'); assert.equal(d.byText('button', 'Save memory').disabled, true); return; }
      await d.click(d.byText('button', 'Save memory'));
      await d.settle();
      assert.deepEqual(d.world.projects[0].memories, ['One', 'Two, mine', 'Three']);
    });
  }
});

test('memory: what he types while it is being saved stays in the box, and the next save starts from what this one sent', async () => {
  const save = held();
  await withDom(async (d) => {
    await memoryCard(d, 'One\nTwo\nThree\nFour');
    await d.click(d.byText('button', 'Save memory'));
    await d.settle();
    // "Four" is on its way to the server when he takes it out again: it must not come back as a line from elsewhere.
    await d.setValue(d.q('textarea'), 'One\nTwo\nThree\nFive');
    // Saved, together with a line another device had added.
    d.world.projects[0].memories = ['One', 'Two', 'Three', 'Four', 'From elsewhere'];
    save.answer(json({ ok: true, memories: d.world.projects[0].memories }));
    await d.settle();
    assert.equal(d.q('textarea')?.value, 'One\nTwo\nThree\nFive');
    save.over = true;
    await d.click(d.byText('button', 'Save memory'));
    await d.settle();
    assert.equal(!!d.q('textarea'), false);
    assert.deepEqual(d.world.projects[0].memories, ['One', 'Two', 'Three', 'Five', 'From elsewhere']);
  }, { onRequest: (...a) => (save.over ? undefined : save.onRequest(...a)) });
});

test('memory: more lines, or a longer one, than the server keeps: said, and not saved cut', async () => {
  const rust = require('node:fs').readFileSync(path.join(ROOT, '..', 'rs', 'crates', 'server-projects', 'src', 'config.rs'), 'utf8');
  const most = Number(/const MEMORIES_MAX: usize = (\d+);/.exec(rust)[1]), longest = Number(/wtf16::slice\(js::trim\(m\), (\d+)\)/.exec(rust)[1]);
  await withDom(async (d) => {
    const lines = (n) => Array.from({ length: n }, (_, i) => `Line ${i}`).join('\n');
    const over = () => d.q('[data-memory-over]')?.textContent ?? '', off = () => d.byText('button', 'Save memory').disabled;
    await memoryCard(d, lines(most + 2));
    assert.deepEqual([over(), off()], [`The memory holds ${most} lines at most. These are ${most + 2}.`, true]);
    await d.setValue(d.q('textarea'), `${lines(most)}\n\n`);
    assert.deepEqual([over(), off()], ['', false]);
    await d.setValue(d.q('textarea'), `One\n${'x'.repeat(longest + 1)}`);
    assert.match(over(), new RegExp(`A line holds ${longest} characters at most\\. This one is longer: “x{40}…”`));
    assert.equal(off(), true);
    await d.setValue(d.q('textarea'), 'x'.repeat(longest));
    assert.deepEqual([over(), off()], ['', false]);
    assert.equal(configs(d.world).length, 0);
  });
});

test('memory: Forget takes the line that was asked about, also when the list moved under the question', async () => {
  await withDom(async (d) => {
    await memoryCard(d);
    await d.click(d.q('button[aria-label="Forget: Two"]'));
    d.world.projects[0].memories = ['New first', 'One', 'Two', 'Three'];
    d.w.dispatchEvent(new d.w.Event('noevia:workspace-changed'));
    await d.settle();
    assert.match(d.q('[role=alertdialog]').textContent, /“Two”/);
    await d.click(d.byText('[role=alertdialog] button', 'Forget'));
    await d.settle();
    assert.deepEqual([...d.world.projects[0].memories].sort(), ['New first', 'One', 'Three']);
  });
});

test('memory: a line corrected elsewhere is not forgotten unseen; the card says so and shows it, even when the page cannot be read again', async () => {
  let down = false;
  await withDom(async (d) => {
    await memoryCard(d);
    await d.click(d.q('button[aria-label="Forget: Two"]'));
    d.world.projects[0].memories = ['One', 'Two, corrected', 'Three'];
    down = true;
    await d.click(d.byText('[role=alertdialog] button', 'Forget'));
    await d.settle();
    assert.equal(asks(d.q).getAttribute('role'), 'alert');
    assert.deepEqual(d.world.projects[0].memories, ['One', 'Two, corrected', 'Three']);
    await d.click(d.q('button[aria-label="Forget: Two, corrected"]'));
    await d.click(d.byText('[role=alertdialog] button', 'Forget'));
    await d.settle();
    assert.deepEqual(d.world.projects[0].memories, ['One', 'Three']);
    assert.equal(!!asks(d.q), false);
    assert.equal(!!d.q('button[aria-label="Forget: Two, corrected"]'), false);
  }, { onRequest: (u, method) => (down && method === 'GET' && u.endsWith('/api/workspace') ? json({ error: 'HTTP 500' }, 500) : undefined) });
});

// ── 3. Archive and restore ───────────────────────────────────────────────────────────────────

// ── Unsaved words outlive the card, the page and a reload ─────────────────────────────────────

const DRAFTS = 'noevia:project-drafts';
/** Both cards as one account sees them; `leave` is another page, `reload` a new page on the same device. */
const boxes = async (d, { user = 'u1', id = 'p1' } = {}) => {
  const { InstructionsCard, MemoryCard } = await d.load('/src/v2/surfaces/ProjectCards.tsx');
  const { SessionContext } = await d.load('/src/v2/data/session.tsx');
  const h = d.React.createElement, drafts = await d.load('/src/shared/project-drafts.ts');
  const b = {
    show: async () => { await d.mount(h(SessionContext.Provider, { value: { user: { id: user } } }, h(d.live(InstructionsCard, id)), h(d.live(MemoryCard, id)))); await d.settle(); },
    leave: async () => { await d.mount(h('p', null, 'another page')); await d.settle(); },
    reload: async () => { await b.leave(); drafts.forgetPageDrafts(); await b.show(); },
    elsewhere: async (memories) => { d.world.projects[0].memories = memories; d.w.dispatchEvent(new d.w.Event('noevia:workspace-changed')); await d.settle(); },
    pencil: () => d.click(d.q('button[aria-label="Edit memory"]')),
    memory: () => d.q('textarea[aria-label="Project memory"]') ?? d.qa('textarea')[1],
    text: () => b.memory()?.value ?? null,
    instructions: () => d.qa('textarea')[0],
    says: () => d.q('[data-memory-unsaved]')?.textContent ?? '',
    device: () => JSON.parse(d.w.localStorage.getItem(DRAFTS)),
    write: async (text) => { await b.pencil(); await d.setValue(b.memory(), text); },
  };
  await b.show();
  return b;
};
const START = { projects: [project({ instructions: 'Old text', memories: ['One', 'Two'] })] };
const NOT_SAVED = 'You have changes that are not saved yet.';

test('memory: words he leaves unsaved are there when he comes back, open, and it says that they are not saved', async () => {
  await withDom(async (d) => {
    const b = await boxes(d);
    await b.write('One\nTwo\nHalf a line');
    assert.equal(b.says(), NOT_SAVED);
    await b.leave();
    await b.show();
    assert.deepEqual([b.text(), b.says()], ['One\nTwo\nHalf a line', NOT_SAVED]);
    assert.equal(configs(d.world).length, 0, 'nothing was saved on its own');
    await d.click(d.byText('button', 'Save memory'));
    await d.settle();
    assert.deepEqual(d.world.projects[0].memories, ['One', 'Two', 'Half a line']);
    await b.leave();
    await b.show();
    assert.equal(b.text(), null, 'saved: the box stays closed');
    await b.write('Thrown away');
    await d.click(d.byText('button', 'Cancel'));
    await b.leave();
    await b.show();
    await b.pencil();
    assert.equal(b.text(), 'One\nTwo\nHalf a line', 'taken back: it does not return');
  }, START);
});

test('memory: another device changed it while his words lay there: other lines are put together, the same line asks', async () => {
  for (const way of ['leave', 'reload']) {
    await withDom(async (d) => {
      const b = await boxes(d);
      const back = async (memories) => { if (way === 'leave') await b.leave(); await b.elsewhere(memories); if (way === 'leave') await b.show(); else await b.reload(); };
      await b.write('One\nTwo\nMine');
      await back(['One', 'Two', 'Theirs']);
      assert.equal(b.text(), 'One\nTwo\nMine', way);
      await d.click(d.byText('button', 'Save memory'));
      await d.settle();
      assert.deepEqual(configs(d.world).at(-1).body.was, { memories: ['One', 'Two'] }, `${way}: what his words started from`);
      assert.deepEqual(d.world.projects[0].memories, ['One', 'Two', 'Mine', 'Theirs'], `${way}: nobody's line is lost`);
      await b.write('One\nTwo, mine\nMine\nTheirs');
      await back(['One', 'Two, theirs', 'Mine', 'Theirs']);
      await d.click(d.byText('button', 'Save memory'));
      await d.settle();
      assert.equal(!!asks(d.q), true, `${way}: asked`);
      assert.deepEqual(d.world.projects[0].memories, ['One', 'Two, theirs', 'Mine', 'Theirs'], `${way}: and nothing written over`);
      assert.equal(b.text(), 'One\nTwo, mine\nMine\nTheirs', way);
    }, START);
  }
});

test('memory: a save that goes through after he left closes the box, also for a card he has come back to; words typed meanwhile stay', async () => {
  for (const back of ['before', 'after']) for (const more of [false, true]) {
    const save = held(), how = `${back}, ${more}`;
    await withDom(async (d) => {
      const b = await boxes(d);
      await b.write('One\nTwo\nThree');
      await d.click(d.byText('button', 'Save memory'));
      await d.settle();
      if (more) await d.setValue(b.memory(), 'One\nTwo\nThree\nFour');
      await b.leave();
      if (back === 'before') await b.show();
      d.world.projects[0].memories = ['One', 'Two', 'Three'];
      save.answer(json({ ok: true, memories: ['One', 'Two', 'Three'] }));
      await d.settle();
      if (back === 'after') await b.show();
      assert.equal(b.text(), more ? 'One\nTwo\nThree\nFour' : null, how);
      assert.deepEqual(b.device(), more ? { user: 'u1', projects: { p1: { at: b.device().projects.p1.at, memory: { draft: 'One\nTwo\nThree\nFour', base: ['One', 'Two', 'Three'] } } } } : null, how);
    }, { ...START, onRequest: save.onRequest });
  }
});

test('memory: a save that fails after he left is said when he comes back, and his words are there', async () => {
  for (const back of ['before', 'after']) {
    const save = held();
    await withDom(async (d) => {
      const b = await boxes(d);
      await b.write('One\nTwo\nThree');
      await d.click(d.byText('button', 'Save memory'));
      await d.settle();
      await b.leave();
      if (back === 'before') await b.show();
      save.answer(json({ error: 'HTTP 500 /api/x' }, 500));
      await d.settle();
      if (back === 'after') await b.show();
      assert.equal(b.text(), 'One\nTwo\nThree', back);
      assert.equal(d.qa('[role=alert]').some((e) => /Could not save the memory/.test(e.textContent)), true, back);
    }, { ...START, onRequest: save.onRequest });
  }
});

test('a reload keeps the words of both boxes; on the device stand his words, the text they started from, and nothing else', async () => {
  await withDom(async (d) => {
    const b = await boxes(d);
    await d.setValue(b.instructions(), 'New text');
    await b.write('One\nTwo\nThree');
    const kept = b.device();
    assert.deepEqual(kept, { user: 'u1', projects: { p1: { at: kept.projects.p1.at, instructions: { draft: 'New text', base: 'Old text', sent: null }, memory: { draft: 'One\nTwo\nThree', base: ['One', 'Two'] } } } });
    d.world.projects[0].instructions = 'From elsewhere';
    d.w.dispatchEvent(new d.w.Event('noevia:workspace-changed'));
    await b.reload();
    assert.deepEqual([b.instructions().value, b.text(), b.says()], ['New text', 'One\nTwo\nThree', NOT_SAVED]);
    assert.match(choice(d.q)?.textContent ?? '', /changed somewhere else.*From elsewhere/);
    await d.click(d.byText('button', 'Keep mine'));
    await d.click(d.byText('button', 'Save instructions'));
    await d.settle();
    assert.equal(b.device().projects.p1.instructions, undefined, 'saved: gone from the device');
    await d.click(d.byText('button', 'Cancel'));
    assert.equal(b.device(), null, 'taken back: gone, too');
  }, START);
});

test('unsaved words leave the device at a sign-out, when somebody else signs in, and with the project; nobody else sees them', async () => {
  await withDom(async (d) => {
    const state = await d.load('/src/shared/account-device-state.ts'), api = await d.load('/src/shared/api.ts');
    const ends = {
      'a sign-out': () => state.clearDeviceState(),
      'somebody else': () => state.claimDeviceState('u2'),
      'the project deleted': () => api.deleteProject('p1'),
    };
    for (const [how, end] of Object.entries(ends)) {
      state.claimDeviceState('u1');
      const b = await boxes(d);
      await d.setValue(b.instructions(), 'Private');
      await b.write('Private, too');
      await b.leave();
      const other = await boxes(d, { user: 'u2' });
      assert.deepEqual([other.instructions().value, other.text()], ['Old text', null], `${how}: another account in between`);
      await other.leave();
      assert.equal(b.device().user, 'u1', `${how}: control: still there`);
      await end();
      assert.equal(b.device(), null, how);
      await b.show();
      assert.deepEqual([b.instructions().value, b.text()], ['Old text', null], `${how}: nor in the page`);
      await b.leave();
    }
    state.clearDeviceState();
  }, { ...START, onRequest: (u, method) => (method === 'DELETE' ? json({ ok: true }) : undefined) });
});

test('a project that has to do with the Diary keeps its unsaved words in the page and nothing on the device', async () => {
  for (const [over, id] of [[{ sourceFolders: ['Notes', 'Diary/Trips'] }, 'p1'], [{ projectFolder: '/diary' }, 'p1'], [{ id: 'cowork-diary-extras' }, 'cowork-diary-extras']]) {
    await withDom(async (d) => {
      const b = await boxes(d, { id });
      await d.setValue(b.instructions(), 'Private');
      await b.write('Private, too');
      await b.leave();
      await b.show();
      assert.deepEqual([b.instructions().value, b.text()], ['Private', 'Private, too'], id);
      assert.equal(JSON.stringify({ ...d.w.localStorage }).includes('Private'), false, JSON.stringify(over));
      assert.equal(b.device(), null);
      await b.reload();
      assert.deepEqual([b.instructions().value, b.text()], ['Old text', null], id);
    }, { projects: [project({ instructions: 'Old text', memories: ['One'], ...over })] });
  }
  const { ofTheDiary } = await ssr('/src/shared/project-drafts.ts');
  assert.equal(ofTheDiary({ id: 'p1', sourceFolders: ['Notes/Diary of a cook'], projectFolder: 'Work' }), false);
});

test('unsaved words: two tabs do not take each other’s away, a replaced tab writes nothing, and what no box can save is not cut', async () => {
  await withDom(async (d) => {
    const m = await d.load('/src/shared/project-drafts.ts');
    const memory = (draft) => ({ draft, base: [], error: 'why' });
    const stored = () => JSON.parse(d.w.localStorage.getItem(DRAFTS))?.projects.p1?.memory?.draft;
    m.keepDraft('u1', 'p1', 'memory', memory('this tab'), false);
    const other = JSON.parse(d.w.localStorage.getItem(DRAFTS));
    other.projects.p1.memory.draft = 'the other tab';
    d.w.localStorage.setItem(DRAFTS, JSON.stringify(other));
    m.dropDraft('u1', 'p1', 'memory');
    assert.equal(stored(), 'the other tab');
    m.keepDraft('u1', 'p1', 'memory', memory('x'.repeat(40_001)), false);
    assert.equal(stored(), undefined);
    assert.equal(m.unsavedDraft('u1', 'p1', 'memory').draft.length, 40_001);
    m.guardProjectDraftWrites(() => true);
    m.keepDraft('u1', 'p1', 'memory', memory('not mine to write'), false);
    assert.equal(stored(), undefined);
    m.guardProjectDraftWrites((await d.load('/src/shared/account-session.ts')).accountChangedElsewhere);
    d.w.localStorage.setItem(DRAFTS, '{"user":"u1","projects":{"p1":{"at":1,"memory":{"draft":1}},"p2":7}}');
    m.forgetPageDrafts();
    assert.equal(m.unsavedDraft('u1', 'p1', 'memory'), undefined, 'something broken is nothing');
    m.clearProjectDrafts();
  });
});

test('library lists: pinned first then newest, search matches name and description, archived kept apart', async () => {
  const { splitProjects, archivePatch } = await model();
  const list = [
    project({ id: 'a', name: 'Alpha', updatedAt: 10 }),
    project({ id: 'b', name: 'Beta', goal: 'tomato soup', updatedAt: 30 }),
    project({ id: 'c', name: 'Gamma', pinned: true, updatedAt: 5 }),
    project({ id: 'd', name: 'Old tomato notes', archived: true, updatedAt: 99 }),
  ];
  const all = splitProjects(list);
  assert.deepEqual(all.active.map((p) => p.id), ['c', 'b', 'a']);
  assert.deepEqual(all.archived.map((p) => p.id), ['d']);
  const found = splitProjects(list, ' TOMATO ');
  assert.deepEqual(found.active.map((p) => p.id), ['b']);
  assert.deepEqual(found.archived.map((p) => p.id), ['d']);
  assert.deepEqual(archivePatch(true), { archived: true });
  assert.deepEqual(archivePatch(false), { archived: false });
});

test('archive: the menu asks first, nothing changes on Cancel, Archive hides the project and keeps it under Archived; Restore brings it back', async () => {
  await withDom(async ({ React, load, mount, settle, click, key, press, q, qa, byText, world }) => {
    const { Library } = await load('/src/v2/surfaces/Projects.tsx');
    world.projects.push(project({ id: 'p2', name: 'Garden', archived: true }));
    await mount(React.createElement(Library, { onOpen() {}, onNew() {} }));
    await settle();
    const names = () => qa('[data-slot=card-title]').map((n) => n.textContent);
    assert.deepEqual(names(), ['Kitchen'], 'archived projects are not in Yours');
    assert.match(q('[role=tablist]').textContent, /Archived \(1\)/);
    // Archive Kitchen from its menu.
    await key(q('button[aria-label="Kitchen actions"]'), 'Enter');
    await click(byText('[role=menuitem]', 'Archive project'));
    assert.match(q('[role=alertdialog]').textContent, /Archive “Kitchen”\?[\s\S]*Its chats, files and memory are kept/);
    await click(byText('[role=alertdialog] button', 'Cancel'));
    assert.equal(world.projects[0].archived, undefined, 'cancel changes nothing');
    await key(q('button[aria-label="Kitchen actions"]'), 'Enter');
    await click(byText('[role=menuitem]', 'Archive project'));
    await click(byText('[role=alertdialog] button', 'Archive project'));
    await settle();
    assert.deepEqual(world.requests.filter((r) => r.url.endsWith('/p1/config')).map((r) => r.body), [{ archived: true }]);
    assert.deepEqual(names(), [], 'gone from Yours');
    assert.match(q('[role=tablist]').textContent, /Archived \(2\)/);
    assert.match(q('body').textContent, /All your projects are archived/);
    // The Archived tab lists both, each with a Restore button.
    await press(byText('[role=tab]', 'Archived'));
    assert.deepEqual(names().sort(), ['Garden', 'Kitchen']);
    assert.equal(qa('button').filter((b) => b.textContent === 'Restore').length, 2);
    await click(qa('button').filter((b) => b.textContent === 'Restore')[0]);
    await settle();
    assert.equal(world.projects.filter((p) => p.archived).length, 1);
    assert.equal(world.requests.filter((r) => r.url.endsWith('/config')).at(-1).body.archived, false);
    await press(byText('[role=tab]', 'Yours'));
    assert.equal(names().length, 1, 'the restored project is back in Yours');
  });
});

test('archive: a failed change shows plain words and leaves the project where it was', async () => {
  await withDom(async ({ React, load, mount, settle, click, q, qa, press, byText, world }) => {
    const { Library } = await load('/src/v2/surfaces/Projects.tsx');
    world.projects[0].archived = true;
    await mount(React.createElement(Library, { onOpen() {}, onNew() {} }));
    await settle();
    await press(byText('[role=tab]', 'Archived'));
    world.failNext.add('/config');
    await click(qa('button').find((b) => b.textContent === 'Restore'));
    await settle();
    assert.match(q('[role=alert]').textContent, /Could not/);
    assert.equal(world.projects[0].archived, true);
  });
});

test('archived project page says so and offers Restore; an active one offers Archive in its menu', async () => {
  await withDom(async ({ React, load, mount, live, settle, click, q, byText, world }) => {
    const { ProjectHome } = await load('/src/v2/surfaces/Projects.tsx');
    world.projects[0].archived = true;
    const Home = live(ProjectHome);
    await mount(React.createElement(Home));
    await settle();
    assert.match(q('body').textContent, /This project is archived/);
    assert.equal(!!q('button[aria-label="Project actions"]'), false, 'no Archive for an archived project');
    await click(byText('button', 'Restore project'));
    await settle();
    assert.equal(world.projects[0].archived, false);
    assert.doesNotMatch(q('body').textContent, /This project is archived/);
    assert.ok(q('button[aria-label="Project actions"]'));
  });
});

// ── 4. Files ─────────────────────────────────────────────────────────────────────────────────

const stored = (name, extra = {}) => ({ name: `Noevia/Projects/Kitchen/Text/${name}`, source: 'Noevia/Projects/Kitchen', projectFolder: undefined, attachment: { id: `a-${name}`, bytes: 2048, group: 'Text', state: 'extracted' }, ...extra });

test('limits are classic\'s: 25 MB a file, 60 MB for a PDF, said in plain words with the file name', async () => {
  const { fileProblem, sizeText, uploadLimitsNote } = await model();
  assert.equal(fileProblem({ name: 'a.md', size: 25 * 1024 * 1024 }), null);
  assert.match(fileProblem({ name: 'big.md', size: 25 * 1024 * 1024 + 1 }), /^big\.md is 25 MB, over the 25 MB limit/);
  assert.equal(fileProblem({ name: 'book.PDF', size: 60 * 1024 * 1024 }), null);
  assert.match(fileProblem({ name: 'book.pdf', size: 61 * 1024 * 1024 }), /book\.pdf is 61 MB, over the 60 MB limit/);
  assert.match(sizeText(2048), /^2 [kK]B$/);
  assert.match(uploadLimitsNote(), /25 MB per file, 60 MB for a PDF/);
});

test('upload words: stages, saved-as-copy, unreadable originals and server errors in plain language', async () => {
  const { stageText, uploadOutcome, uploadFailureMessage } = await model();
  assert.equal(stageText({ stage: 'Sending file', stageKey: 'sending' }), 'Sending');
  assert.equal(stageText({ stage: 'x', stageKey: 'received' }), 'Received, now reading it');
  assert.equal(stageText({ stage: 'Reading page 3 of 9' }), 'Reading page 3 of 9', 'a server stage is shown as it came');
  assert.deepEqual(uploadOutcome({}, 'a.md', 'a.md'), { text: 'Saved', failed: false });
  assert.match(uploadOutcome({}, 'a (2).md', 'a.md').text, /Saved as a \(2\)\.md, because a file called a\.md is already here/);
  const unreadable = uploadOutcome({ attachment: { state: 'stored', group: 'Documents' } }, 'a.pdf', 'a.pdf');
  assert.equal(unreadable.failed, true);
  assert.match(unreadable.text, /^Kept, but could not be read/);
  assert.match(uploadFailureMessage(Object.assign(new Error('storage returned 401'), { code: 'storageLoginRejected' })), /Storage login rejected/);
  assert.equal(uploadFailureMessage(new Error('HTTP 500'), 'fallback'), 'fallback');
  assert.equal(uploadFailureMessage(new Error('Upload timed out; retry.')), 'Upload timed out; retry.');
});

test('file rows: who may delete what follows classic (stored copy deletes, pasted file is removed from the project, nested linked-folder file is read-only)', async () => {
  const { fileRows, fileAction, deleteCopy } = await model();
  const p = project({
    sourceFolders: ['Notes'],
    projectFolder: 'Noevia/Projects/Kitchen',
    files: [
      stored('menu.md'),
      { name: 'pasted.txt', content: 'hi' },
      { name: 'Notes/week.md', source: 'Notes' },
      { name: 'Notes/deep/old.md', source: 'Notes' },
      { name: 'Noevia/Projects/Kitchen/Documents/scan.pdf', source: 'Noevia/Projects/Kitchen', attachment: { id: 'x', bytes: 10, group: 'Documents', state: 'stored' } },
    ],
    assets: [{ id: 'img1', name: 'old photo.png', mime: 'image/png', bytes: 5 }],
  });
  const { rows, readable, unreadable } = fileRows(p);
  const by = (n) => rows.find((r) => r.name === n);
  assert.equal(by('menu.md').action, 'delete');
  assert.equal(by('pasted.txt').action, 'remove');
  assert.equal(by('week.md') ? by('week.md').action : by('Notes/week.md').action, 'delete');
  assert.equal(fileAction(p, p.files[3]), 'none');
  assert.equal(by('old photo.png').kind, 'image');
  assert.equal(by('old photo.png').action, 'remove');
  assert.equal(by('old photo.png').path, 'img1');
  assert.equal(rows.find((r) => r.name === 'scan.pdf').unreadable, true);
  assert.equal(unreadable, 1);
  assert.equal(readable, 5, 'the unreadable original is not counted');
  assert.match(by('menu.md').originalHref, /^\/api\/projects\/p1\/uploads\/original\?name=/);
  assert.match(deleteCopy({ label: 'menu.md', action: 'delete' }).body, /from Noevia and from your storage/);
  assert.match(deleteCopy({ label: 'pasted.txt', action: 'remove' }).body, /Nothing else is deleted/);
});

const note = (w, name, text = 'hello', type = 'text/markdown') => new w.File([text], name, { type });
const fakeApi = (world, over = {}) => ({
  plan: async () => { throw new Error('no plan expected'); },
  upload: async (id, body, progress) => {
    progress({ stage: 'Sending file', stageKey: 'sending', percent: 50 });
    const p = world.projects.find((x) => x.id === id);
    p.projectFolder = 'Noevia/Projects/Kitchen';
    p.files.push(stored(body.name));
    return { name: body.name, path: body.name, bytes: 5, attachment: { state: 'extracted', group: 'Text' } };
  },
  ...over,
});
const choose = (act, input, files) => act(async () => { Object.defineProperty(input, 'files', { value: files, configurable: true }); input.dispatchEvent(new input.ownerDocument.defaultView.Event('change', { bubbles: true })); });

test('files card: Add files sends each file, shows progress and the saved state, and the list reads it back', async () => {
  await withDom(async ({ React, load, mount, live, settle, act, q, qa, w, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    const sent = [];
    const api = fakeApi(world, { upload: async (id, body, progress) => { sent.push(body); return fakeApi(world).upload(id, body, progress); } });
    await mount(React.createElement(live(FilesCard, 'p1', { api })));
    await settle();
    assert.match(q('[data-slot=card]').textContent, /No files yet/);
    assert.doesNotMatch(q('[data-slot=card]').textContent, /classic/i);
    assert.match(q('[data-slot=card]').textContent, /Up to 25 MB per file, 60 MB for a PDF/);
    await choose(act, q('input[type=file]'), [note(w, 'menu.md'), note(w, 'plan.txt', 'x', 'text/plain')]);
    await settle(80);
    assert.deepEqual(sent.map((b) => b.name), ['menu.md', 'plan.txt']);
    assert.equal(Buffer.from(sent[0].dataBase64, 'base64').toString(), 'hello', 'the file body is sent as base64');
    assert.deepEqual(qa('[aria-label="Project files"] li').map((li) => li.querySelector('.truncate').textContent), ['menu.md', 'plan.txt']);
    assert.match(q('[aria-label="Adding files"]').textContent, /Saved/);
    assert.match(q('[data-slot=card]').textContent, /Dismiss/);
  });
});

test('files card: a name already used is saved as a numbered copy and the screen says so; a too-big file is refused with its size', async () => {
  await withDom(async ({ React, load, mount, live, settle, act, q, w, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    world.projects[0].files = [{ name: 'menu.md' }];
    const names = [];
    const api = fakeApi(world, { upload: async (id, body, progress) => { names.push(body.name); return fakeApi(world).upload(id, body, progress); } });
    await mount(React.createElement(live(FilesCard, 'p1', { api })));
    await settle();
    const huge = note(w, 'huge.pdf', 'x');
    Object.defineProperty(huge, 'size', { value: 61 * 1024 * 1024 });
    await choose(act, q('input[type=file]'), [note(w, 'menu.md'), huge]);
    await settle(80);
    assert.deepEqual(names, ['menu (2).md'], 'the big file never reaches the server');
    const text = q('[aria-label="Adding files"]').textContent;
    assert.match(text, /Saved as menu \(2\)\.md, because a file called menu\.md is already here/);
    assert.match(text, /huge\.pdf is 61 MB, over the 60 MB limit/);
    assert.ok(q('[aria-label="Adding files"] [role=alert]'), 'the refused file is an alert');
  });
});

test('files card: a failed upload says it in plain words and the next file still goes', async () => {
  await withDom(async ({ React, load, mount, live, settle, act, q, w, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    let calls = 0;
    const api = fakeApi(world, { upload: async (id, body, progress) => { calls += 1; if (calls === 1) throw new Error('POST /api/projects/p1/upload failed: HTTP 503'); return fakeApi(world).upload(id, body, progress); } });
    await mount(React.createElement(live(FilesCard, 'p1', { api })));
    await settle();
    await choose(act, q('input[type=file]'), [note(w, 'a.md'), note(w, 'b.md')]);
    await settle(80);
    const lines = [...w.document.querySelectorAll('[aria-label="Adding files"] > div')].map((d) => d.textContent);
    assert.match(lines[0], /This file could not be added\. Try again\./);
    assert.doesNotMatch(lines[0], /api|503/);
    assert.match(lines[1], /Saved/);
    assert.equal(calls, 2);
  });
});

test('files card: dropping files adds them; dragging over shows the drop hint; a drag with no files is ignored', async () => {
  await withDom(async ({ React, load, mount, live, settle, act, q, w, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    const names = [];
    const api = fakeApi(world, { upload: async (id, body, progress) => { names.push(body.name); return fakeApi(world).upload(id, body, progress); } });
    await mount(React.createElement(live(FilesCard, 'p1', { api })));
    await settle();
    const card = q('[data-slot=card]');
    const drag = (type, data) => act(async () => { const e = new w.Event(type, { bubbles: true, cancelable: true }); e.dataTransfer = data; card.dispatchEvent(e); return e; });
    await drag('dragover', { types: ['text/plain'], files: [] });
    assert.doesNotMatch(card.textContent, /Drop the files or the folder to add/);
    await drag('dragover', { types: ['Files'], files: [], dropEffect: '' });
    assert.match(card.textContent, /Drop the files or the folder to add them to this project/);
    await drag('drop', { types: ['Files'], files: [note(w, 'dropped.md')] });
    await settle(80);
    assert.deepEqual(names, ['dropped.md']);
    assert.doesNotMatch(card.textContent, /Drop the files or the folder to add/);
  });
});

test('files card: Delete asks first; deleting a stored file removes it from storage, removing a pasted one only edits the project, an old image has its own call', async () => {
  await withDom(async ({ React, load, mount, live, settle, click, q, byText, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    world.projects[0].projectFolder = 'Noevia/Projects/Kitchen';
    world.projects[0].files = [stored('menu.md'), { name: 'pasted.txt', content: 'hi' }];
    world.projects[0].assets = [{ id: 'img1', name: 'old photo.png', mime: 'image/png', bytes: 5 }];
    await mount(React.createElement(live(FilesCard, 'p1', { api: fakeApi(world) })));
    await settle();
    // Cancel changes nothing.
    await click(q('button[aria-label="Delete menu.md"]'));
    assert.match(q('[role=alertdialog]').textContent, /Delete “menu\.md”\?[\s\S]*from Noevia and from your storage/);
    await click(byText('[role=alertdialog] button', 'Cancel'));
    assert.equal(world.projects[0].files.length, 2);
    assert.equal(world.requests.filter((r) => r.method === 'DELETE').length, 0);
    // Confirm: storage delete.
    await click(q('button[aria-label="Delete menu.md"]'));
    await click(byText('[role=alertdialog] button', 'Delete file'));
    await settle();
    const del = world.requests.find((r) => r.method === 'DELETE');
    assert.match(del.url, /\/api\/projects\/p1\/files$/);
    assert.equal(del.body.path, 'Noevia/Projects/Kitchen/Text/menu.md');
    assert.deepEqual(world.projects[0].files.map((f) => f.name), ['pasted.txt']);
    assert.equal(!!q('button[aria-label="Delete menu.md"]'), false);
    // A pasted file is removed from the project by a settings change.
    await click(q('button[aria-label="Remove pasted.txt"]'));
    assert.match(q('[role=alertdialog]').textContent, /Nothing else is deleted/);
    await click(byText('[role=alertdialog] button', 'Remove file'));
    await settle();
    assert.deepEqual(world.projects[0].files, []);
    // An earlier image upload.
    await click(q('button[aria-label="Remove old photo.png"]'));
    await click(byText('[role=alertdialog] button', 'Remove file'));
    await settle();
    assert.deepEqual(world.projects[0].assets, []);
    assert.match(q('[data-slot=card]').textContent, /No files yet/);
  });
});

test('files card: a failed delete says so in plain words and the file stays listed', async () => {
  await withDom(async ({ React, load, mount, live, settle, click, q, byText, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    world.projects[0].files = [stored('menu.md')];
    await mount(React.createElement(live(FilesCard, 'p1', { api: fakeApi(world) })));
    await settle();
    world.failNext.add('/files');
    await click(q('button[aria-label="Delete menu.md"]'));
    await click(byText('[role=alertdialog] button', 'Delete file'));
    await settle();
    assert.match(q('[role=alert]').textContent, /Could not/);
    assert.equal(world.projects[0].files.length, 1);
    assert.equal(!!q('[role=alertdialog]'), false, 'the dialog closes and the error stays on the card');
  });
});

test('files card: statuses are plain (ready, waiting, could not be read) and a kept original sits in its own list with its reason', async () => {
  await withDom(async ({ React, load, mount, live, settle, q, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    world.projects[0].files = [
      stored('ok.md'),
      { name: 'queued.pdf', source: 'Notes', document: { state: 'queued' } },
      { name: 'scan.pdf', source: 'Noevia/Projects/Kitchen', attachment: { id: 's', bytes: 9, group: 'Documents', state: 'stored', reasonId: 'noOcrText' } },
      { name: 'gone.md', textMissing: true },
    ];
    await mount(React.createElement(live(FilesCard, 'p1', { api: fakeApi(world) })));
    await settle();
    const text = q('[data-slot=card]').textContent;
    assert.match(text, /Ready/);
    assert.match(text, /Waiting to be read/);
    assert.match(text, /Its text is missing/);
    assert.match(text, /Kept but not readable \(1\)/);
    assert.match(q('[aria-label="Files that could not be read"]').textContent, /scan\.pdf/);
    assert.doesNotMatch(text, /Native text ready|HTTP|undefined/);
  });
});

// ── 4b. The composer's Add menu ──────────────────────────────────────────────────────────────

test('composer: no Add menu anywhere; on a project page the paperclip adds files to the project', async () => {
  await withDom(async ({ React, load, mount, settle, click, act, q, qa, w, world }) => {
    const { Composer } = await load('/src/v2/components/Composer.tsx');
    // A free chat composer: nothing to put a file in, so no paperclip, and no + menu.
    await mount(React.createElement(Composer, { project: null, showModel: false }));
    await settle();
    assert.equal(!!q('button[aria-label="Add"]'), false, 'no + menu');
    assert.equal(!!q('button[data-control="attach"]'), false, 'nowhere to put a file, so no paperclip');
    // A project's own page (no chat files): the paperclip adds to the project.
    await mount(React.createElement(Composer, { project: world.projects[0], showModel: false }));
    await settle();
    assert.equal(!!q('button[aria-label="Add"]'), false, 'no + menu');
    assert.equal(q('button[data-control="attach"]').getAttribute('aria-label'), 'Add files to this project');
    // The paperclip opens the file picker.
    const picker = q('input[aria-label="Choose files to add to this project"]');
    let opened = 0;
    picker.click = () => { opened += 1; };
    await click(q('button[data-control="attach"]'));
    assert.equal(opened, 1);
    // A file over the limit is refused on the spot, in words, before anything is sent.
    const huge = new w.File(['x'], 'huge.pdf', { type: 'application/pdf' });
    Object.defineProperty(huge, 'size', { value: 61 * 1024 * 1024 });
    await act(async () => { Object.defineProperty(picker, 'files', { value: [huge], configurable: true }); picker.dispatchEvent(new w.Event('change', { bubbles: true })); });
    await settle();
    assert.match(q('[aria-label="Adding files"]').textContent, /huge\.pdf is 61 MB, over the 60 MB limit/);
    assert.equal(world.requests.filter((r) => r.url.includes('/upload')).length, 0);
  });
});

// ── 5. Folder import ────────────────────────────────────────────────────────────────────────

test('folder words: a one-sentence summary and a plain reason for every kind of left-out item', async () => {
  const { folderSummary, skipText, folderLimitsNote } = await model();
  assert.equal(folderSummary({ added: 2, updated: 1, unchanged: 0, failed: 0, skipped: [] }), 'Folder imported: 2 files added, 1 file updated.');
  assert.equal(folderSummary({ added: 1, updated: 0, unchanged: 3, failed: 1, skipped: [{ path: 'a', code: 'hidden' }] }), 'Folder imported: 1 file added, 3 files already here, 1 item left out, 1 file could not be added.');
  assert.equal(folderSummary({ added: 0, updated: 0, unchanged: 0, failed: 0, skipped: [] }), 'Nothing in that folder could be added.');
  const limits = { maxFiles: 1000, maxBytes: 100 * 1024 * 1024, projectSources: 1000, projectDocuments: 200, projectImages: 12 };
  assert.match(skipText({ path: 'x', code: 'system' }, limits), /left out on purpose/);
  assert.match(skipText({ path: 'x', code: 'unsupported' }, limits), /cannot read this kind of file/);
  assert.match(skipText({ path: 'x', code: 'fileLimit' }, limits), /1000 files/);
  assert.match(skipText({ path: 'x', code: 'sizeLimit' }, limits), /100 MB/);
  assert.match(skipText({ path: 'x', code: 'imageLimit', max: 12 }, limits), /most pictures \(12\)/);
  assert.equal(skipText({ path: 'x', code: 'failed', reason: 'The file changed.' }, limits), 'The file changed.');
  assert.match(folderLimitsNote(limits), /1000 files and 100 MB.*\.git and node_modules/);
});

const inFolder = (w, rel, text = 'hello') => { const f = new w.File([text], rel.split('/').pop(), { type: 'text/plain' }); Object.defineProperty(f, 'webkitRelativePath', { value: rel }); return f; };
const limits = { maxFiles: 1000, maxBytes: 100 * 1024 * 1024, projectSources: 1000, projectDocuments: 200, projectImages: 12 };

test('folder import: tool folders never leave the browser, the server plan decides, each accepted file goes with its path and the plan id, and the result says what happened', async () => {
  await withDom(async ({ React, load, mount, live, settle, act, q, byText, w, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    const planned = [], sent = [];
    const api = fakeApi(world, {
      plan: async (id, entries) => {
        planned.push(...entries.map((e) => e.path));
        return { importId: 'imp-1', limits, accepted: [{ path: 'notes/a.md', size: 5, change: 'new' }, { path: 'notes/docs/b.md', size: 5, change: 'changed' }], unchanged: [{ path: 'notes/same.md' }], skipped: [{ path: 'notes/huge.md', code: 'sizeLimit', reason: 'over' }] };
      },
      upload: async (id, body, progress) => { sent.push(body); return fakeApi(world).upload(id, body, progress); },
    });
    await mount(React.createElement(live(FilesCard, 'p1', { api })));
    await settle();
    const input = q('input[aria-label="Choose a folder to add"]');
    assert.ok(input.hasAttribute('webkitdirectory'), 'a folder picker');
    await choose(act, input, [inFolder(w, 'notes/a.md'), inFolder(w, 'notes/docs/b.md'), inFolder(w, 'notes/same.md'), inFolder(w, 'notes/huge.md'), inFolder(w, 'notes/node_modules/x.js'), inFolder(w, 'notes/.git/config'), inFolder(w, 'notes/photo.raw')]);
    await settle(120);
    assert.deepEqual(planned.sort(), ['notes/a.md', 'notes/docs/b.md', 'notes/huge.md', 'notes/same.md'], 'only readable, non-tool files are sent to the plan');
    assert.deepEqual(sent.map((b) => [b.name, b.relativePath, b.importId]), [['a.md', 'notes/a.md', 'imp-1'], ['b.md', 'notes/docs/b.md', 'imp-1']]);
    const result = q('[aria-label="Folder import result"]');
    assert.match(result.textContent, /Folder imported: 1 file added, 1 file updated, 1 file already here, 4 items left out\./);
    const reasons = result.textContent;
    assert.match(reasons, /notes\/node_modules \(1 file\)/);
    assert.match(reasons, /Over the size limit of 100 MB for one import/);
    assert.match(reasons, /Noevia cannot read this kind of file/);
    assert.match(q('[aria-label="Adding files"]').textContent, /Updated/);
  });
});

test('folder import: a plan that fails says so in plain words and adds nothing', async () => {
  await withDom(async ({ React, load, mount, live, settle, act, q, w, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    let uploads = 0;
    const api = fakeApi(world, { plan: async () => { throw new Error('POST /api/projects/p1/folder-import/plan failed: HTTP 500'); }, upload: async () => { uploads += 1; } });
    await mount(React.createElement(live(FilesCard, 'p1', { api })));
    await settle();
    await choose(act, q('input[aria-label="Choose a folder to add"]'), [inFolder(w, 'notes/a.md')]);
    await settle(60);
    assert.match(q('[role=alert]').textContent, /The folder could not be checked\. Try again\./);
    assert.doesNotMatch(q('[role=alert]').textContent, /api|500/);
    assert.equal(uploads, 0);
  });
});

test('folder import: a failed file is counted and listed with its reason while the others still go; dropping a folder walks it', async () => {
  await withDom(async ({ React, load, mount, live, settle, act, q, w, world }) => {
    const { FilesCard } = await load('/src/v2/surfaces/ProjectFiles.tsx');
    let n = 0;
    const api = fakeApi(world, {
      plan: async () => ({ importId: 'imp-2', limits, accepted: [{ path: 'dropme/a.md', size: 5, change: 'new' }, { path: 'dropme/b.md', size: 5, change: 'new' }], unchanged: [], skipped: [] }),
      upload: async (id, body, progress) => { n += 1; if (n === 1) throw Object.assign(new Error('storage returned 401'), { code: 'storageLoginRejected' }); return fakeApi(world).upload(id, body, progress); },
    });
    await mount(React.createElement(live(FilesCard, 'p1', { api })));
    await settle();
    // A dropped folder: entries as the browser's File and Directory Entries API gives them.
    const file = (name) => ({ isFile: true, isDirectory: false, name, fullPath: `/dropme/${name}`, file: (ok) => ok(new w.File(['x'], name)) });
    const dir = { isFile: false, isDirectory: true, name: 'dropme', fullPath: '/dropme', createReader() { let done = false; return { readEntries(ok) { if (done) ok([]); else { done = true; ok([file('a.md'), file('b.md')]); } } }; } };
    const card = q('[data-slot=card]');
    await act(async () => { const e = new w.Event('drop', { bubbles: true, cancelable: true }); e.dataTransfer = { types: ['Files'], files: [], items: [{ kind: 'file', webkitGetAsEntry: () => dir }] }; card.dispatchEvent(e); });
    await settle(150);
    const result = q('[aria-label="Folder import result"]');
    assert.match(result.textContent, /1 file added, 1 item left out, 1 file could not be added/);
    assert.match(result.textContent, /Storage login rejected/);
    assert.equal(n, 2);
  });
});
