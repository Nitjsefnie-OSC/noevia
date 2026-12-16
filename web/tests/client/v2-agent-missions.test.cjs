'use strict';
// PR 5b: Missions and tools. Letters from the agents, one tool's commit history with diffs and undo, and replies into the existing steer
// queues. The backend is another lane's: these stubs follow the contract at the top of src/v2/data/missions-api.ts.
if (!globalThis.DOMRect) {
  globalThis.DOMRect = class {
    constructor(x = 0, y = 0, w = 0, h = 0) {
      this.x = x; this.y = y; this.width = w; this.height = h;
      this.top = y; this.left = x; this.right = x + w; this.bottom = y + h;
    }
  };
}
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const sha = (c) => c.repeat(40);
const [HEAD, MID, FIRST, UNDONE] = ['a', 'b', 'c', 'd'].map(sha);
const commit = (id, message, extra = {}) => ({ sha: id, at: Date.parse('2026-12-16T05:00:00Z'), author: 'Hermes', message, test: 'pass', files: 1, reverts: null, revertable: true, ...extra });
const letter = (id, verb, extra = {}) => ({ id, at: Date.parse('2026-12-16T05:00:00Z'), agent: 'Hermes', tool: 'disk-report', verb, summary: `summary ${id}`, sha: HEAD, reply: null, ...extra });
const PATCH = '@@ -1 +1 @@\n-old line\n+<img src=x onerror="window.__xss=1">';

/** A small contract-following backend; `over` answers first. */
function backend({ letters = [letter('l1', 'repaired')], over = () => undefined } = {}) {
  const world = { commits: [commit(HEAD, 'Skip sleeping drives'), commit(MID, 'Show GB', { test: 'fail' }), commit(FIRST, 'First version', { revertable: false })] };
  const handler = (rel, method, body) => {
    const u = new URL(rel, 'http://localhost');
    const p = u.pathname;
    const first = over(p, method, body, u, world);
    if (first !== undefined) return first;
    if (p === '/api/missions/letters') return { letters, next: null };
    if (p === '/api/missions/tools') return { tools: [{ name: 'disk-report', agent: 'Hermes', head: world.commits[0].sha, lastGood: HEAD, updatedAt: world.commits[0].at }] };
    if (p === '/api/missions/tools/disk-report/commits') return { tool: 'disk-report', head: world.commits[0].sha, lastGood: HEAD, commits: world.commits, next: null };
    if (p.startsWith('/api/missions/tools/disk-report/commits/')) return { sha: p.split('/').pop(), files: [{ path: 'report.py', status: 'modified', additions: 1, deletions: 1, patch: PATCH, truncated: false }] };
    if (p === '/api/missions/tools/disk-report/revert') {
      world.commits.unshift(commit(UNDONE, 'Undo: Skip sleeping drives', { reverts: body.sha }));
      return { head: UNDONE, revertSha: UNDONE };
    }
    return undefined;
  };
  return { handler, world };
}

async function mountPage(d, props = {}) {
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { MissionsPage } = await d.ssr('/src/v2/surfaces/Missions.tsx');
  await d.mount(d.React.createElement(MissionsPage, props));
  await d.settle(150);
}

const posts = (d, path) => d.requests.filter((r) => r.method === 'POST' && r.url.startsWith(path));

test('contract parsing drops anything that is not a well-formed letter, tool or commit', async () => {
  await withDom(server, {}, async (d) => {
    const m = await d.ssr('/src/v2/data/missions-api.ts');
    assert.equal(m.parseLetter(letter('ok', 'built')).verb, 'built');
    for (const bad of [null, letter('v', 'deleted'), letter('t', 'built', { tool: '../etc' }), letter('', 'built')]) assert.equal(m.parseLetter(bad), null);
    assert.equal(m.parseLetter(letter('s', 'built', { sha: 'abc1234' })).sha, null, 'a short sha is not a commit address');
    assert.equal(m.parseLetter(letter('r', 'built', { reply: { kind: 'run', id: '../x' } })).reply, null);
    assert.equal(m.parseLetter(letter('r2', 'built', { reply: { kind: 'mail', id: 'x' } })).reply, null);
    assert.equal(m.parseCommit({ sha: 'HEAD' }), null);
    assert.equal(m.parseCommit(commit(HEAD, 'x', { revertable: 'yes' })).revertable, false);
    assert.equal(m.parseTool({ name: 'a/b', head: HEAD }), null);
    await assert.rejects(() => m.fetchHistory('..'), /invalid_tool/);
    await assert.rejects(() => m.revertCommit('disk-report', 'HEAD~1', HEAD), /invalid_sha/);
    assert.equal(d.requests.filter((r) => r.url.includes('/api/missions')).length, 0, 'an invalid name never reaches the server');
  });
});

test('the feed reads as short letters and lists the tools; a server without the routes says so', async () => {
  const letters = [letter('l1', 'built'), letter('l2', 'reverted'), letter('l3', 'failed', { sha: null })];
  await withDom(server, { hash: '#/agents/missions', handler: backend({ letters }).handler }, async (d) => {
    await mountPage(d);
    assert.deepEqual(d.qa('[data-letter] h3').map((n) => n.textContent), ['Built disk-report', 'Undid a change to disk-report', "Couldn't finish disk-report"]);
    assert.ok(d.q('[data-letter="l1"]').textContent.includes('summary l1'));
    assert.equal(d.q('[data-letter="l1"] [data-letter-change]').textContent.trim(), HEAD.slice(0, 7));
    assert.ok(d.q('[data-mission-tool="disk-report"]'));
    assert.equal(d.q('[data-letter-reply]'), null, 'no reply without a queue to put it in');
    await d.click(d.q('[data-letter="l1"] [data-letter-change]'));
    assert.equal(d.w.location.hash, `#/agents/missions/disk-report/${HEAD}`);
  });
  await withDom(server, { hash: '#/agents/missions' }, async (d) => {
    await mountPage(d);
    assert.ok(d.q('[data-missions-unavailable]'), 'a 404 is "not offered", not an error');
    assert.equal(d.q('[data-missions-error]'), null);
  });
});

test('a reply goes into the steer queue the letter names, and keeps the words when the run takes no more', async () => {
  const letters = [letter('run', 'repaired', { reply: { kind: 'run', id: 'run-1' } }), letter('ses', 'built', { reply: { kind: 'session', id: 'sess-1' } })];
  let steerable = false;
  const over = (p, method) => {
    if (p === '/api/agents/runs/run-1/steer') return steerable ? { steerable: true, steer: { id: 's1', instruction: 'x', createdAt: 1, appliedAt: null } } : { steerable: false, reason: 'past_steerable_point' };
    if (p === '/hermes/api/sessions/sess-1/queue' && method === 'POST') return { item: { id: `q_${'0'.repeat(32)}`, text: 'x', position: 0 } };
    return undefined;
  };
  await withDom(server, { hash: '#/agents/missions', handler: backend({ letters, over }).handler }, async (d) => {
    await mountPage(d);
    const send = async (id, text) => {
      const open = d.q(`[data-letter="${id}"] [data-letter-reply]`);
      if (open) await d.click(open);
      await d.setValue(d.q(`[data-letter="${id}"] input`), text);
      await d.click(d.q(`[data-letter="${id}"] [data-letter-send]`));
      await d.settle(100);
    };
    await send('run', 'use TB instead');
    assert.equal(d.q('[data-letter="run"] [data-reply-note]').getAttribute('data-reply-note'), 'warn');
    assert.equal(d.q('[data-letter="run"] input').value, 'use TB instead', 'nothing was queued, so nothing is lost');
    steerable = true;
    await send('run', 'use TB instead');
    assert.equal(d.q('[data-letter="run"] input').value, '');
    assert.equal(d.q('[data-letter="run"] [data-reply-note]').getAttribute('data-reply-note'), 'ok');
    assert.equal(posts(d, '/api/agents/runs/run-1/steer').at(-1).body.text, 'use TB instead');
    await send('ses', '  add a total  ');
    assert.deepEqual(posts(d, '/hermes/api/sessions/sess-1/queue').map((r) => r.body), [{ text: 'add a total' }]);
  });
});

test('the drawer shows the timeline and the diff as plain text, and undo sends the head the person was looking at', async () => {
  const api = backend();
  await withDom(server, { hash: `#/agents/missions/disk-report/${HEAD}`, handler: api.handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report', sha: HEAD });
    const drawer = () => d.q('[data-tool-drawer="disk-report"]');
    assert.ok(drawer(), 'the address opens the drawer');
    assert.deepEqual(d.qa('[data-commit]').map((n) => n.getAttribute('data-commit')), [HEAD, MID, FIRST]);
    assert.ok(d.q(`[data-commit="${HEAD}"] [data-commit-current]`) && d.q(`[data-commit="${HEAD}"] [data-commit-last-good]`));
    assert.equal(d.q(`[data-commit="${MID}"] [data-commit-test]`).getAttribute('data-commit-test'), 'fail');
    assert.equal(d.q(`[data-revert="${FIRST}"]`), null, 'the first version cannot be undone');
    const pre = drawer().querySelector('pre');
    assert.ok(pre.textContent.includes('<img src=x'), 'the patch is shown as text');
    assert.equal(drawer().querySelector('img'), null);
    assert.deepEqual([...pre.querySelectorAll('span.d')].map((n) => n.textContent.trim()), ['-old line']);
    assert.equal(pre.querySelectorAll('span.a').length, 1);
    await d.click(d.q(`[data-revert="${HEAD}"]`));
    await d.settle(150);
    assert.deepEqual(posts(d, '/api/missions/tools/disk-report/revert').map((r) => r.body), [{ sha: HEAD, expectHead: HEAD }]);
    assert.equal(d.q('[data-revert-note="ok"]').textContent, `Undone in ${UNDONE.slice(0, 7)}.`);
    assert.equal(d.qa('[data-commit]')[0].getAttribute('data-commit'), UNDONE, 'the history is read again');
  });
});

test('undo explains a moved head and a conflict, and changes nothing', async () => {
  for (const [code, words] of [['head_moved', 'changed while you were looking'], ['revert_conflict', 'later changes build on it']]) {
    const over = (p) => (p.endsWith('/revert') ? new Response(JSON.stringify({ error: code }), { status: 409 }) : undefined);
    await withDom(server, { hash: '#/agents/missions/disk-report', handler: backend({ over }).handler }, async (d) => {
      await mountPage(d, { tool: 'disk-report' });
      await d.click(d.q(`[data-revert="${MID}"]`));
      await d.settle(150);
      assert.ok(d.q('[data-revert-note="err"]').textContent.includes(words), `${code}: ${d.q('[data-revert-note="err"]').textContent}`);
      assert.equal(d.qa('[data-commit]').length, 3);
    });
  }
});

test('a linked commit that is pages back is found and opened', async () => {
  const over = (p, method, body, u) => {
    if (p !== '/api/missions/tools/disk-report/commits') return undefined;
    return u.searchParams.get('before') === HEAD
      ? { tool: 'disk-report', head: HEAD, lastGood: null, commits: [commit(FIRST, 'First version')], next: null }
      : { tool: 'disk-report', head: HEAD, lastGood: null, commits: [commit(HEAD, 'Newest')], next: HEAD };
  };
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report', sha: FIRST });
    assert.equal(d.q(`[data-commit="${FIRST}"] button[aria-expanded]`).getAttribute('aria-expanded'), 'true');
    assert.ok(d.q(`[data-commit="${FIRST}"] pre`));
    await d.click(d.q(`[data-revert="${FIRST}"]`));
    await d.settle(150);
    assert.ok(d.q(`[data-commit="${FIRST}"]`), 'undoing a commit from an older page leaves it in the list');
  });
});

test('older letters stay when the newest page is read again, and a page with a gap starts over', async () => {
  await withDom(server, {}, async (d) => {
    const { mergeLetters } = await d.ssr('/src/v2/surfaces/Missions.tsx');
    const at = (id, n) => ({ ...letter(id, 'built'), at: n });
    const old = { letters: [at('b', 2), at('a', 1)], next: null, tools: [] };
    assert.deepEqual(mergeLetters(old, [at('c', 3), at('b', 2)], 2).letters.map((l) => l.id), ['c', 'b', 'a']);
    assert.deepEqual(mergeLetters(old, [at('z', 9), at('y', 8)], 8), { letters: [at('z', 9), at('y', 8)], next: 8 });
  });
});

test('Agents offers the page only while the server lists the switch', async () => {
  for (const on of [false, true]) {
    const over = (p) => {
      if (p === '/api/features') return { flags: { agents: true, ...(on ? { agentMissions: true } : {}) } };
      return undefined;
    };
    await withDom(server, { hash: '#/agents/missions', handler: backend({ over }).handler }, async (d) => {
      if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      d.w.localStorage.clear();
      const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
      const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
      const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
      const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
      const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
      const h = d.React.createElement;
      await d.mount(h(AreasProvider, null, h(UnfinishedProvider, null, h(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, h(ActiveTasksProvider, null, h(AgentsSurface))))));
      await d.settle(300);
      assert.equal(Boolean(d.q('[data-missions-page]')), on);
      assert.equal(d.requests.some((r) => r.url.startsWith('/api/missions')), on, on ? 'the page reads its routes' : 'switched off, nothing is asked');
    });
  }
});
