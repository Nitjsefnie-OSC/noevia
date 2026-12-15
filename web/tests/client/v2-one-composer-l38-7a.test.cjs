'use strict';
// L38 PR 7a: one Composer. Chat, Projects and Personas draw the same component, the Chat | Task switch and its "Task runs inside a project" banner are gone,
// the + menu holds only working items, and the approval words are the same on every Agents surface. jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openProject } = require('./v2-project-world.cjs');

const ROOT = path.join(__dirname, '..', '..');
const read = (...p) => fs.readFileSync(path.join(ROOT, ...p), 'utf8');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CONTROLS = ['attach', 'plus', 'web', 'model', 'send'];
const controls = (root) => [...root.querySelectorAll('[data-control]')].map((el) => el.getAttribute('data-control'));

const FREE = [{ id: 'f1', title: 'Loose chat', updatedAt: 2, createdAt: 1 }];
const chatWorld = (flags = { codeHarness: true }) => (rel) => {
  if (rel === '/api/features') return { flags };
  if (rel === '/api/workspace') return { projects: [], freeChats: FREE };
  if (/\/history$/.test(rel)) return { history: [], revision: 'r1' };
  if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
  if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
  if (rel.includes('/context')) return { project: null };
  return undefined;
};
async function chatHome(d, unfinished) {
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const surface = d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface));
  if (unfinished === undefined) await d.mount(surface);
  else { const { UnfinishedOverride } = await d.ssr('/src/v2/lib/unfinished.tsx'); await d.mount(d.React.createElement(UnfinishedOverride, { value: unfinished }, surface)); }
  await d.settle(300);
}

test('Chat home and a project page show exactly the same composer controls (snapshot)', async () => {
  let chat;
  await withDom(server, { role: 'admin', hash: '#/chat', handler: chatWorld() }, async (d) => {
    await chatHome(d);
    chat = controls(d.q('.composer'));
  });
  let project;
  await openProject(server, { role: 'admin', flags: { codeHarness: true } }, async (d) => {
    project = controls(d.q('.composer'));
  });
  assert.deepEqual(chat, CONTROLS, 'Chat home');
  assert.deepEqual(project, CONTROLS, 'project page');
  assert.deepEqual(chat, project, 'the same list, in the same order');
});

test('the composer has no Chat | Task switch and no "Task runs inside a project" banner, for any role, on Chat and on a project page', async () => {
  const GONE = /Task runs inside a project|Runs a coding task|Open Projects/;
  for (const role of ['admin', 'member']) {
    await withDom(server, { role, hash: '#/chat', handler: chatWorld() }, async (d) => {
      await chatHome(d);
      assert.equal(d.qa('[role="radiogroup"]').length, 0, role);
      assert.equal(d.q('button[data-mode-trigger]'), null, role);
      assert.doesNotMatch(d.text(), GONE, role);
    });
  }
  await openProject(server, { role: 'admin', flags: { codeHarness: true } }, async (d) => {
    assert.equal(d.qa('[role="radiogroup"]').length, 0);
    assert.doesNotMatch(d.text(), GONE);
  });
});

test('the + menu holds only items that work, with the unfinished switch on or off', async () => {
  for (const unfinished of [false, true]) {
    await withDom(server, { role: 'admin', hash: '#/chat', handler: chatWorld() }, async (d) => {
      await chatHome(d, unfinished);
      await d.act(async () => { d.q('button[data-control="plus"]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
      await d.settle();
      const items = d.qa('[role=menuitem]');
      assert.deepEqual(items.map((i) => i.textContent.trim()), ['Tools and connections'], `unfinished=${unfinished}`);
      assert.equal(items.filter((i) => i.hasAttribute('data-disabled') || i.getAttribute('aria-disabled') === 'true').length, 0, 'nothing disabled');
    });
  }
});

test('attach still works: the paperclip opens the chat\'s file picker and, on a project page, the project\'s', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: chatWorld() }, async (d) => {
    await chatHome(d);
    const picker = d.q('input[type="file"]');
    let opened = 0;
    picker.click = () => { opened += 1; };
    await d.click(d.q('button[data-control="attach"]'));
    assert.equal(opened, 1, 'chat');
  });
  await openProject(server, { role: 'admin' }, async (d) => {
    const picker = d.q('.composer input[type="file"]');
    assert.ok(picker, 'the project picker is in the composer');
    let opened = 0;
    picker.click = () => { opened += 1; };
    await d.click(d.q('.composer button[data-control="attach"]'));
    assert.equal(opened, 1, 'project page');
  });
});

test('the Web chip and the Auto model picker stay until automatic web arrives (PR 7b)', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: chatWorld() }, async (d) => {
    await chatHome(d);
    assert.ok(d.q('button[data-control="web"][aria-pressed]'), 'Web chip');
    assert.match(d.q('[data-control="model"]').textContent, /Auto/);
  });
});

test('Personas use the same Composer component, and the Chat | Task switch component is deleted from the build', () => {
  assert.match(read('src', 'v2', 'surfaces', 'Assistants.tsx'), /import \{ Composer \} from '..\/components\/Composer'/);
  assert.match(read('src', 'v2', 'surfaces', 'Projects.tsx'), /import \{ Composer \} from '..\/components\/Composer'/);
  assert.match(read('src', 'v2', 'surfaces', 'Chat.tsx'), /import \{ Composer \} from '..\/components\/Composer'/);
  assert.equal(fs.existsSync(path.join(ROOT, 'src', 'v2', 'components', 'ModeSwitch.tsx')), false);
  assert.equal(fs.existsSync(path.join(ROOT, 'src', 'v2', 'data', 'task-access.ts')), false);
  assert.doesNotMatch(read('src', 'v2', 'surfaces', 'Chat.tsx'), /ModeToggle|ModeCaption|chooseMode/);
});

test('"Task runs inside a project" is in no source file the build reads', () => {
  const hits = [];
  const walk = (dir) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isDirectory()) walk(p);
      else if (/\.(ts|tsx|css|html)$/.test(e.name) && /Task runs inside a project/i.test(fs.readFileSync(p, 'utf8'))) hits.push(path.relative(ROOT, p));
    }
  };
  walk(path.join(ROOT, 'src'));
  assert.deepEqual(hits, []);
});

test('the approval words are the same on the menu, the chip and the phone: Ask first / Approve for me / No approvals', async () => {
  const LOCALES = fs.readdirSync(path.join(ROOT, 'src', 'v2', 'i18n', 'agents')).filter((f) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(f) && f !== 'en-US.ts');
  assert.ok(LOCALES.length >= 9);
  const value = (src, key) => (src.match(new RegExp(`"${key.replace(/\./g, '\\.')}": "(.*)",?\\s*$`, 'm')) || [])[1];
  for (const file of LOCALES) {
    const src = read('src', 'v2', 'i18n', 'agents', file);
    for (const [label, chip] of [['agents.appr.manual', 'agents.appr.chipManual'], ['agents.appr.auto', 'agents.appr.chipAuto'], ['agents.appr.skip', 'agents.appr.chipSkip'], ['agents.draft.ask', 'agents.appr.chipManual']]) {
      assert.ok(value(src, chip), `${file} ${chip}`);
      assert.equal(value(src, label), value(src, chip), `${file}: ${label} reads like ${chip}`);
    }
  }
  const en = read('src', 'v2', 'i18n', 'agents', 'en-GB.ts');
  assert.equal(value(en, 'agents.draft.ask'), 'Ask first');
  assert.doesNotMatch(en, /"Ask me"|Manually approve|Automatically approve|Skip all approvals/);
});
