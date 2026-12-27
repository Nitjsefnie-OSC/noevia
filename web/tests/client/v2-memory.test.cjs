'use strict';
// G3 Memory (account): what the assistant remembers about the signed-in person, for every member. jsdom through Vite
// SSR with a fetch stub that records every request (not a real browser: no layout, no focus rings, no real timing).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { configure } = require('../../qa/project-was.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function world(over = {}) {
  const st = { memories: ['I live in Oslo', 'I prefer metric units'], useProjectMemories: true, failRead: false, failWrite: false, failWorkspace: false, failProjectSave: false,
    projects: [{ id: 'p-home', name: 'HomeLab', memories: ['Uses Unraid', 'Backups run at night'] }, { id: 'p-empty', name: 'Garden', memories: [] }, { id: 'p-kitchen', name: 'Kitchen', memories: ['Vegetarian dinners'] }], ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/workspace') return st.failWorkspace ? json({ error: 'GET /api/workspace failed: 500' }, 500) : { projects: st.projects.map((p) => ({ ...p, goal: '', instructions: '', files: [], chats: [] })), freeChats: [] };
    let pm;
    if ((pm = /^\/api\/projects\/([^/]+)\/config$/.exec(rel)) && method === 'POST') {
      if (st.failProjectSave) return json({ error: 'POST /api/projects/x/config failed: 500' }, 500);
      const [status, said] = configure(st.projects.find((p) => p.id === pm[1]), body);
      return status === 200 ? said : json(said, status);
    }
    if (rel !== '/api/account/memory') return undefined;
    if (method === 'GET') return st.failRead ? json({ error: 'GET /api/account/memory failed: 500' }, 500) : { memories: st.memories, useProjectMemories: st.useProjectMemories, updatedAt: 1, maxItems: 4, maxItemChars: 300 };
    if (st.failWrite) return json({ error: 'PUT /api/account/memory failed: 500' }, 500);
    st.memories = body.memories; st.useProjectMemories = body.useProjectMemories;
    return { memories: st.memories, useProjectMemories: st.useProjectMemories, updatedAt: 2, maxItems: 4, maxItemChars: 300 };
  };
  return { st, handler };
}

const writes = (requests) => requests.filter((r) => r.method === 'PUT');
const buttonIn = (d, root, label) => d.qa(`${root} button`).find((b) => b.textContent.trim() === label);
const mountPane = async (d) => { (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache(); const m = await d.ssr('/src/v2/shell/MemoryPane.tsx'); await d.mount(d.React.createElement(m.MemoryPane)); await d.settle(); };

test('a member sees what the assistant remembers, and no administrator request is sent', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /I live in Oslo/); assert.match(t, /I prefer metric units/);
    assert.match(t, /2 of 4 lines used/);
    assert.match(t, /nothing is added automatically/i);
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []);
    assert.deepEqual(d.requests.map((r) => `${r.method} ${r.url}`).sort(), ['GET /api/account/memory', 'GET /api/workspace'], 'the account list and the projects\' own lines, nothing else');
  });
});

test('an empty memory says so in plain words and still lets the person add a line', async () => {
  const { handler, st } = world({ memories: [] });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.match(d.text(), /Nothing is remembered yet/);
    assert.equal(d.byText('button', 'Forget everything'), undefined, 'nothing to clear');
    await d.setValue(d.q('input[placeholder="I prefer metric units"]'), '  I   like tea ');
    await d.click(d.byText('button', 'Remember this'));
    await d.settle();
    assert.deepEqual(writes(d.requests).map((r) => r.body), [{ memories: ['I like tea'], useProjectMemories: true }]);
    assert.deepEqual(st.memories, ['I like tea']);
    assert.match(d.text(), /Remembered/);
  });
});

test('editing a line saves it and the screen shows what the server kept', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.q('button[aria-label="Edit: I live in Oslo"]'));
    const input = d.q('input[aria-label="Edit this line"]');
    assert.equal(input.value, 'I live in Oslo');
    await d.setValue(input, 'I live in Bergen');
    await d.click(d.byText('button', 'Save'));
    await d.settle();
    assert.deepEqual(writes(d.requests).map((r) => r.body), [{ memories: ['I live in Bergen', 'I prefer metric units'], useProjectMemories: true }]);
    assert.deepEqual(st.memories, ['I live in Bergen', 'I prefer metric units']);
    assert.match(d.text(), /I live in Bergen/); assert.doesNotMatch(d.text(), /I live in Oslo/);
    assert.equal(d.q('input[aria-label="Edit this line"]'), null, 'edit field closed');
  });
});

test('emptying an edit asks before forgetting, and Cancel changes nothing', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.q('button[aria-label="Edit: I live in Oslo"]'));
    await d.setValue(d.q('input[aria-label="Edit this line"]'), '   ');
    await d.click(d.byText('button', 'Save'));
    assert.ok(d.q('[role="alertdialog"]'), 'a confirmation opened');
    assert.match(d.q('[role="alertdialog"]').textContent, /I live in Oslo/);
    assert.deepEqual(writes(d.requests), [], 'nothing was sent yet');
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Cancel'));
    assert.deepEqual(writes(d.requests), []);
    assert.ok(d.q('input[aria-label="Edit this line"]'), 'the edit stays open so nothing is lost');
  });
});

test('forgetting one line is confirmed first, says it cannot be undone, then removes only that line', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.q('button[aria-label="Forget: I prefer metric units"]'));
    const dialog = d.q('[role="alertdialog"]');
    assert.match(dialog.textContent, /I prefer metric units/);
    assert.match(dialog.textContent, /cannot be undone/);
    assert.deepEqual(writes(d.requests), [], 'asking sent nothing');
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Cancel'));
    assert.deepEqual(writes(d.requests), []);
    await d.click(d.q('button[aria-label="Forget: I prefer metric units"]'));
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Forget'));
    await d.settle();
    assert.deepEqual(writes(d.requests).map((r) => r.body), [{ memories: ['I live in Oslo'], useProjectMemories: true }]);
    assert.deepEqual(st.memories, ['I live in Oslo']);
    assert.match(d.text(), /Forgotten/);
  });
});

test('clearing everything states how many lines go, and needs a confirmation', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.byText('button', 'Forget everything'));
    const dialog = d.q('[role="alertdialog"]');
    assert.match(dialog.textContent, /all 2 lines/);
    assert.match(dialog.textContent, /cannot be undone/);
    assert.match(dialog.textContent, /projects and the Diary is not affected/);
    assert.deepEqual(writes(d.requests), []);
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Forget everything'));
    await d.settle();
    assert.deepEqual(writes(d.requests).map((r) => r.body), [{ memories: [], useProjectMemories: true }]);
    assert.deepEqual(st.memories, []);
    assert.match(d.text(), /Nothing is remembered yet/);
  });
});

test('the project-memory switch keeps the lines and sends the new choice', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.q('button[role="switch"][aria-label="Also use what my projects remember"]'));
    await d.settle();
    assert.deepEqual(writes(d.requests).map((r) => r.body), [{ memories: ['I live in Oslo', 'I prefer metric units'], useProjectMemories: false }]);
    assert.equal(st.useProjectMemories, false);
  });
});

test('a failed read says so plainly, keeps the page, and Try again recovers', async () => {
  const { handler, st } = world({ failRead: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /could not be loaded/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/, 'no route or status text');
    assert.ok(d.byText('button', 'Try again'));
    assert.equal(d.q('button[role="switch"]').disabled, true, 'nothing can be changed while the list is unknown');
    assert.equal(d.q('input[placeholder="I prefer metric units"]'), null, 'cannot add on top of an unread list');
    st.failRead = false;
    await d.click(d.byText('button', 'Try again'));
    await d.settle();
    assert.match(d.text(), /I live in Oslo/);
    assert.doesNotMatch(d.text(), /could not be loaded/);
  });
});

test('a failed save says so plainly and the list on screen is unchanged', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    st.failWrite = true;
    await d.click(d.q('button[aria-label="Forget: I live in Oslo"]'));
    await d.click(buttonIn(d, '[role="alertdialog"]', 'Forget'));
    await d.settle();
    const t = d.text();
    assert.match(t, /That did not save/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/);
    assert.match(t, /I live in Oslo/, 'still listed: it was not forgotten');
    assert.deepEqual(st.memories, ['I live in Oslo', 'I prefer metric units']);
  });
});

test('the list is full: adding is switched off and the page says how to make room', async () => {
  const { handler } = world({ memories: ['a', 'b', 'c', 'd'] });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.match(d.text(), /4 of 4 lines used\. To add more, forget a line first/);
    assert.equal(d.byText('button', 'Remember this').disabled, true);
  });
});

test('the Settings dialog lists Memory for a member', async () => {
  const { handler } = world();
  await withDom(server, { hash: '#/settings/memory', role: 'member', handler }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(Host));
    await d.settle();
    assert.ok(d.q('[data-settings-section="memory"]'), 'Memory is a section inside Chat & Assistant');
    assert.match(d.text(), /What the assistant remembers about you/);
    assert.match(d.text(), /I live in Oslo/);
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []);
  });
});

// ── Projects' own lines (classic Settings > Memory lists them; each is forgotten or cleared through the project's own settings) ──

const projectGroup = (d, name) => d.q(`[role="group"][aria-label="What ${name} remembers"]`);

test('each project that remembers something is listed with its own lines; one with none is not', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.ok(projectGroup(d, 'HomeLab'));
    assert.ok(projectGroup(d, 'Kitchen'));
    assert.equal(projectGroup(d, 'Garden'), null, 'a project with no lines is left out');
    assert.match(projectGroup(d, 'HomeLab').textContent, /Uses Unraid/);
    assert.match(projectGroup(d, 'HomeLab').textContent, /Backups run at night/);
    assert.equal(d.requests.filter((r) => r.method !== 'GET').length, 0, 'reading changes nothing');
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []);
  });
});

test('Forget on one project line asks first, then saves the remaining lines through that project\'s own settings', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.q('button[aria-label="Forget in HomeLab: Uses Unraid"]'));
    assert.match(d.q('[role="alertdialog"]').textContent, /no longer be sent in HomeLab/);
    assert.match(d.q('[role="alertdialog"]').textContent, /cannot be undone/);
    assert.equal(d.requests.filter((r) => r.method === 'POST').length, 0, 'nothing is sent before the confirm');
    await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === 'Cancel'));
    assert.equal(d.requests.filter((r) => r.method === 'POST').length, 0);
    await d.click(d.q('button[aria-label="Forget in HomeLab: Uses Unraid"]'));
    await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === 'Forget'));
    await d.settle();
    const post = d.requests.find((r) => r.method === 'POST');
    assert.equal(post.url, '/api/projects/p-home/config');
    assert.deepEqual(post.body, { memories: ['Backups run at night'], was: { memories: ['Uses Unraid', 'Backups run at night'] } });
    assert.deepEqual(st.projects.find((p) => p.id === 'p-home').memories, ['Backups run at night']);
    assert.doesNotMatch(projectGroup(d, 'HomeLab').textContent, /Uses Unraid/);
    assert.match(projectGroup(d, 'Kitchen').textContent, /Vegetarian dinners/, 'another project is untouched');
    assert.equal(d.requests.filter((r) => r.url === '/api/account/memory' && r.method === 'PUT').length, 0, 'the account list is not written');
  });
});

test('Clear a project names the consequence, empties only that project, and the project then disappears from the list', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.qa('button').find((b) => b.textContent.trim() === 'Clear Kitchen…'));
    const text = d.q('[role="alertdialog"]').textContent;
    assert.match(text, /Kitchen will forget its 1 line/);
    assert.match(text, /What you remember about yourself and the Diary are not affected/);
    await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === 'Clear it'));
    await d.settle();
    assert.deepEqual(d.requests.find((r) => r.method === 'POST').body, { memories: [], was: { memories: ['Vegetarian dinners'] } });
    assert.deepEqual(st.projects.find((p) => p.id === 'p-kitchen').memories, []);
    assert.equal(projectGroup(d, 'Kitchen'), null);
    assert.ok(projectGroup(d, 'HomeLab'));
    assert.match(d.text(), /Kitchen forgot everything it remembered/);
  });
});

test('a project line changed on another device: what was only added there stays; what was corrected is not forgotten, and the current list is shown', async () => {
  const { st, handler } = world();
  const home = () => st.projects.find((p) => p.id === 'p-home');
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const forget = async () => {
      await d.click(d.q('button[aria-label="Forget in HomeLab: Uses Unraid"]'));
      await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === 'Forget'));
      await d.settle();
    };
    home().memories = ['Uses Unraid 7', 'Backups run at night'];
    await forget();
    assert.deepEqual(home().memories, ['Uses Unraid 7', 'Backups run at night']);
    assert.match(d.text(), /changed somewhere else since you opened this, so nothing was saved/);
    assert.match(projectGroup(d, 'HomeLab').textContent, /Uses Unraid 7/);
    home().memories = ['Uses Unraid 7', 'Backups run at night', 'New rack'];
    await d.click(d.q('button[aria-label="Forget in HomeLab: Uses Unraid 7"]'));
    await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === 'Forget'));
    await d.settle();
    assert.deepEqual(home().memories, ['Backups run at night', 'New rack']);
    assert.match(projectGroup(d, 'HomeLab').textContent, /New rack/);
  });
});

test('a failed project save says so in a fixed sentence and leaves the lines as they were', async () => {
  const { handler } = world({ failProjectSave: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.q('button[aria-label="Forget in HomeLab: Uses Unraid"]'));
    await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === 'Forget'));
    await d.settle();
    const t = d.text();
    assert.match(t, /That did not save, so what HomeLab remembers is unchanged/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/);
    assert.match(projectGroup(d, 'HomeLab').textContent, /Uses Unraid/);
  });
});

test('a failed read of the projects keeps the account half working, with Try again; the switch off marks project lines as not sent', async () => {
  const w = world({ failWorkspace: true });
  await withDom(server, { role: 'member', handler: w.handler }, async (d) => {
    await mountPane(d);
    assert.match(d.text(), /What your projects remember could not be loaded/);
    assert.doesNotMatch(d.text(), /\/api\/|500|failed:/);
    assert.match(d.text(), /I live in Oslo/, 'the account list still shows');
    w.st.failWorkspace = false;
    await d.click(d.qa('button').find((b) => b.textContent.trim() === 'Try again'));
    await d.settle();
    assert.ok(projectGroup(d, 'HomeLab'));
  });
  const off = world({ useProjectMemories: false });
  await withDom(server, { role: 'member', handler: off.handler }, async (d) => {
    await mountPane(d);
    assert.match(projectGroup(d, 'HomeLab').textContent, /not being sent/);
  });
});
