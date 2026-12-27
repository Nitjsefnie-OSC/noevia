'use strict';
// Every Settings pane: a server body like {"error":"boom"} or "HTTP 500 /api/x" never reaches the screen. A failed
// READ always shows the pane's own plain sentence; a failed WRITE shows the server's words only when they read as a
// short sentence for a person. jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const JUNK = ['boom', 'error', 'Internal Server Error', 'HTTP 500 /api/x', 'GET /api/x failed: 500', 'TypeError: x is undefined'];
const LEAK = /boom|\berror\b|Internal Server|\/api\/|HTTP 500|failed: 500|TypeError/i;

test('plainError keeps a short sentence and drops codes, status lines, routes and stack text', async () => {
  const { plainError } = await server.ssrLoadModule('/src/lib/../v2/lib/errors.ts');
  for (const j of JUNK) assert.equal(plainError(new Error(j), 'Plain.'), 'Plain.', j);
  assert.equal(plainError(new Error('That username is already taken.'), 'Plain.'), 'That username is already taken.');
  assert.equal(plainError('boom', 'Plain.'), 'Plain.');
  assert.equal(plainError(new Error('x'.repeat(200)), 'Plain.'), 'Plain.');
});

const ADV = { length: 'auto', tone: 'auto', formatting: 'auto', emoji: 'auto' };
const ME = { id: 'u1', username: 'someone', displayName: 'Someone', role: 'admin', disabled: false };
const ANA = { id: 'u2', username: 'ana', displayName: 'Ana Reyes', role: 'member', disabled: false };
const FEATURE = { id: 'previews', name: 'previews', label: 'Previews', description: 'Show previews of files in chat.', enabled: true, source: 'admin', locked: false, env: 'PREVIEWS' };
const bad = (j) => json({ error: j }, 500);

/** Mounts a pane against a server that answers every read with `read` and every write with `write`. */
function paneWorld(read, write) {
  return (rel, method) => {
    const reading = method === 'GET';
    const fail = reading ? read : write;
    if (rel === '/api/account/instructions') return fail ? bad(fail) : reading ? { text: 'Be brief.', style: 'default', advanced: ADV, language: '', maxChars: 200 } : { text: 'Be brief.', style: 'default', advanced: ADV, language: '', maxChars: 200 };
    if (rel === '/api/account/memory') return fail ? bad(fail) : { memories: ['I live in Oslo'], useProjectMemories: true, updatedAt: 1, maxItems: 4, maxItemChars: 300 };
    if (rel === '/api/account/retention') {
      if (reading) return read ? bad(read) : { days: 0, periods: [30, 90, 365], preview: { 30: 2, 90: 1, 365: 0 } };
      return write ? bad(write) : { days: 0, deleted: 0 };
    }
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/admin/users' && reading) return read ? bad(read) : { users: [ME, ANA] };
    if (/^\/api\/admin\/users\/u2\/disabled$/.test(rel)) return write ? bad(write) : { ok: true };
    if (rel === '/api/admin/features' && reading) return read ? bad(read) : { features: [FEATURE] };
    if (/^\/api\/admin\/features\//.test(rel)) return write ? bad(write) : FEATURE;
    return undefined;
  };
}

const PANES = [
  ['Assistant', '/src/v2/shell/AssistantPane.tsx', 'AssistantPane', /could not be loaded/],
  ['Memory', '/src/v2/shell/MemoryPane.tsx', 'MemoryPane', /could not be loaded/],
  ['Your data', '/src/v2/shell/DataPane.tsx', 'DataPane', /could not be loaded/],
  ['Members', '/src/v2/shell/AdminPanes.tsx', 'MembersPane', /could not be loaded/],
];

/** The server's switches as Settings shows them on the page Layout (they used to be a page of their own). */
async function mountSwitches(d) {
  const { useServerSwitches } = await d.ssr('/src/v2/data/server-switches.ts');
  const { FeatureRows, FeatureRowsFailed } = await d.ssr('/src/v2/shell/FeatureRows.tsx');
  const h = d.React.createElement;
  const Host = () => { const from = useServerSwitches(true); return h('div', null, h(FeatureRows, { place: 'Layout', from }), h(FeatureRowsFailed, { from })); };
  await d.mount(h(Host));
  await d.settle();
}

test('Switches: a failed read shows a plain sentence, never the server\'s words', async () => {
  for (const j of JUNK) {
    await withDom(server, { role: 'admin', handler: paneWorld(j, null) }, async (d) => {
      await mountSwitches(d);
      assert.match(d.text(), /could not be loaded/, j);
      assert.doesNotMatch(d.text(), LEAK, j);
    });
  }
});

async function mount(d, file, name) {
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const m = await d.ssr(file);
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(m[name])));
  await d.settle();
}

for (const [label, file, name, says] of PANES) {
  test(`${label}: a failed read shows the pane's plain sentence, never the server's words`, async () => {
    for (const j of JUNK) {
      await withDom(server, { role: 'admin', handler: paneWorld(j, null) }, async (d) => {
        await mount(d, file, name);
        assert.match(d.text(), says, `${label} / ${j}`);
        assert.doesNotMatch(d.text(), LEAK, `${label} / ${j}`);
      });
    }
  });
}

test('Assistant: a failed save never shows the server\'s junk', async () => {
  for (const j of JUNK) {
    await withDom(server, { role: 'member', handler: paneWorld(null, j) }, async (d) => {
      await mount(d, '/src/v2/shell/AssistantPane.tsx', 'AssistantPane');
      await d.setValue(d.q('textarea'), 'New rule');
      await d.click(d.byText('button', 'Save'));
      await d.settle();
      assert.match(d.text(), /That did not save/, j);
      assert.doesNotMatch(d.text(), LEAK, j);
    });
  }
});

test('Memory: a failed save never shows the server\'s junk', async () => {
  for (const j of JUNK) {
    await withDom(server, { role: 'member', handler: paneWorld(null, j) }, async (d) => {
      await mount(d, '/src/v2/shell/MemoryPane.tsx', 'MemoryPane');
      await d.setValue(d.q('input[placeholder="I prefer metric units"]'), 'I like tea');
      await d.click(d.byText('button', 'Remember this'));
      await d.settle();
      assert.match(d.text(), /That did not save/, j);
      assert.doesNotMatch(d.text(), LEAK, j);
    });
  }
});

test('Features: a failed change never shows the server\'s junk', async () => {
  for (const j of JUNK) {
    await withDom(server, { role: 'admin', handler: paneWorld(null, j) }, async (d) => {
      await mountSwitches(d);
      await d.click(d.q('button[role="switch"][aria-label="Preview surfaces"]')); // the page's own name for it, not the server's
      await d.settle();
      assert.match(d.text(), /could not be changed/, j);
      assert.doesNotMatch(d.text(), LEAK, j);
    });
  }
});

test('Members: a failed switch-off never shows the server\'s junk', async () => {
  for (const j of JUNK) {
    await withDom(server, { role: 'admin', handler: paneWorld(null, j) }, async (d) => {
      await mount(d, '/src/v2/shell/AdminPanes.tsx', 'MembersPane');
      await d.click(d.byText('button', 'Switch off'));
      await d.settle();
      await d.click([...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => b.textContent.trim() === 'Switch off'));
      await d.settle();
      assert.doesNotMatch(d.text(), LEAK, j);
      assert.match(d.text(), /could not|did not|Try again/i, j);
    });
  }
});

test('Your data: a failed retention save never shows the server\'s junk', async () => {
  for (const j of JUNK) {
    await withDom(server, { role: 'member', handler: paneWorld(null, j) }, async (d) => {
      await mount(d, '/src/v2/shell/DataPane.tsx', 'DataPane');
      const radio = d.qa('[role="radiogroup"][aria-label="Delete chats I have not touched for"] [role="radio"]').find((b) => b.textContent.trim() === 'After 30 days');
      await d.click(radio);
      await d.settle();
      const go = [...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => b.textContent.trim().startsWith('Turn on'));
      if (go) { await d.click(go); await d.settle(); }
      assert.doesNotMatch(d.text(), LEAK, j);
    });
  }
});
