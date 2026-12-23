'use strict';
// Settings > Memory > Brain memory: the signed-in person's own switches (GET and PUT /api/memory/settings), behind the `memorySettings`
// server flag. It only stores the choice. jsdom through Vite SSR with a fetch stub that records every request (no layout).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const OFF = { master: false, paused: false, chats: false, projects: false, agents: false, cloudOk: false, diary: false };
function world(over = {}) {
  const st = { rec: { ...OFF, ...(over.rec || {}) }, flag: over.flag !== false, failRead: !!over.failRead, failWrite: false, unreadable: !!over.unreadable };
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: st.flag ? { memorySettings: true } : {} };
    if (rel === '/api/account/memory') return { memories: [], useProjectMemories: true, updatedAt: 1, maxItems: 50, maxItemChars: 300 };
    if (rel === '/api/workspace') return { projects: [] };
    if (rel !== '/api/memory/settings') return undefined;
    if (method === 'GET') return st.failRead ? json({ error: 'nope' }, 500) : { ...st.rec, brainContextChars: 12000, projectSettings: {}, ...(st.unreadable ? { unreadable: true } : {}) };
    if (st.failWrite) return json({ error: 'The server could not save that.' }, 500);
    st.rec = { ...st.rec, ...body };
    return { ...st.rec, brainContextChars: 12000, projectSettings: {} };
  };
  return { st, handler };
}
const mountPane = async (d) => { (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache(); const m = await d.ssr('/src/v2/shell/BrainMemorySection.tsx'); await d.mount(d.React.createElement(m.BrainMemorySection)); await d.settle(); await d.settle(); };
const flag = (d, name) => d.q(`[data-brain-flag="${name}"]`);
const puts = (d) => d.requests.filter((r) => r.method === 'PUT' && r.url === '/api/memory/settings');

test('Settings > Memory does not show them while nothing uses them (the section below is kept for when Novie\'s memory does)', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const m = await d.ssr('/src/v2/shell/MemoryPane.tsx');
    await d.mount(d.React.createElement(m.MemoryPane));
    await d.settle();
    assert.deepEqual(d.qa('[data-brain-flag]'), []);
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/memory/settings'), []);
  });
});

test('both roles see their own seven switches, all off, with the cloud line', async () => {
  for (const role of ['member', 'admin']) {
    const { handler } = world();
    await withDom(server, { role, handler }, async (d) => {
      await mountPane(d);
      const names = d.qa('[data-brain-flag]').map((e) => e.getAttribute('data-brain-flag'));
      assert.deepEqual(names, ['master', 'paused', 'chats', 'projects', 'agents', 'diary', 'cloudOk'], role);
      assert.ok(d.qa('[data-brain-flag]').every((e) => e.getAttribute('aria-checked') === 'false'), `${role}: all off`);
      assert.match(d.text(), /cloud models never get your brain or Diary notes\./i);
      assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), [], `${role}: no administrator request`);
    });
  }
});

test('a switch sends one PUT naming only that key and then shows the server\'s answer', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(flag(d, 'master')); await d.settle(); await d.settle();
    assert.deepEqual(puts(d).map((r) => r.body), [{ master: true }]);
    assert.equal(st.rec.master, true);
    assert.equal(flag(d, 'master').getAttribute('aria-checked'), 'true');
    assert.equal(flag(d, 'cloudOk').getAttribute('aria-checked'), 'false');
    assert.match(d.text(), /Saved\./);
  });
});

test('a failed save keeps the switch as it was and says so', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    st.failWrite = true;
    await d.click(flag(d, 'agents')); await d.settle(); await d.settle();
    assert.equal(flag(d, 'agents').getAttribute('aria-checked'), 'false');
    assert.match(d.text(), /could not save that/i);
  });
});

test('without the flag nothing is shown and nothing is requested', async () => {
  const { handler } = world({ flag: false });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.equal(d.qa('[data-brain-flag]').length, 0);
    assert.doesNotMatch(d.text(), /Brain memory/);
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/memory/settings'), []);
  });
});

test('a read failure offers Try again; an unreadable record is flagged and shows everything off', async () => {
  const bad = world({ failRead: true });
  await withDom(server, { role: 'member', handler: bad.handler }, async (d) => {
    await mountPane(d);
    assert.match(d.text(), /memory switches could not be loaded/);
    assert.equal(d.qa('[data-brain-flag]').length, 0);
  });
  const dmg = world({ unreadable: true });
  await withDom(server, { role: 'member', handler: dmg.handler }, async (d) => {
    await mountPane(d);
    assert.match(d.text(), /could not be read, so everything is treated as off/);
    assert.ok(d.qa('[data-brain-flag]').every((e) => e.getAttribute('aria-checked') === 'false'));
  });
});

test('Diary and Cloud models are locked off: disabled, off even if the record says on, and never sent', async () => {
  const { handler } = world({ rec: { diary: true, cloudOk: true, master: true } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    for (const name of ['diary', 'cloudOk']) {
      const el = flag(d, name);
      assert.equal(el.getAttribute('aria-checked'), 'false', `${name} reads off`);
      assert.ok(el.disabled || el.getAttribute('data-disabled') !== null, `${name} is disabled`);
      await d.click(el); await d.settle();
    }
    assert.equal(flag(d, 'master').getAttribute('aria-checked'), 'true', 'the other switches still follow the record');
    assert.deepEqual(puts(d), [], 'a locked switch sends nothing');
    assert.match(d.text(), /Diary notes are sealed/);
    assert.match(d.text(), /cloud models never get your brain or Diary notes/i);
  });
});

test('a damaged record (non-boolean values) renders every switch off', async () => {
  const handler = (rel, method) => {
    if (rel === '/api/features') return { flags: { memorySettings: true } };
    if (rel === '/api/account/memory') return { memories: [], useProjectMemories: true, updatedAt: 1, maxItems: 50, maxItemChars: 300 };
    if (rel === '/api/workspace') return { projects: [] };
    if (rel === '/api/memory/settings' && method === 'GET') return { master: 'true', paused: 1, chats: 'yes', projects: {}, agents: [true], diary: 'on', cloudOk: 'true' };
    return undefined;
  };
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const states = d.qa('[data-brain-flag]').map((e) => e.getAttribute('aria-checked'));
    assert.equal(states.length, 7);
    assert.ok(states.every((x) => x === 'false'), `every switch off: ${states.join(',')}`);
  });
});
