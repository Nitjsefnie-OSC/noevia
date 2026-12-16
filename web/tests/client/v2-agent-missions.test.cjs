'use strict';
// PR 5b: Missions and tools. Letters from the agents, one tool's commit history with diffs and undo, and replies the server delivers.
// The backend is another lane's: these stubs follow the contract at the top of src/v2/data/missions-api.ts.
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
const commit = (id, message, extra = {}) => ({ sha: id, at: Date.parse('2026-12-16T05:00:00Z'), author: 'Hermes', message, test: 'pass', files: 1, reverts: null, revertable: true, revertedBy: null, ...extra });
const letter = (id, verb, extra = {}) => ({ id, at: Date.parse('2026-12-16T05:00:00Z'), agent: 'Hermes', tool: 'disk-report', verb, summary: `summary ${id}`, sha: HEAD, canReply: false, ...extra });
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
      const target = world.commits.find((c) => c.sha === body.sha);
      target.revertedBy = UNDONE;
      world.commits.unshift(commit(UNDONE, `Undo: ${target.message}`, { reverts: body.sha }));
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
    assert.equal(m.parseLetter(letter('r', 'built', { canReply: 'yes' })).canReply, false);
    assert.equal(m.parseLetter(letter('../r', 'built')), null, 'an id that would leave the route is no letter');
    assert.equal(m.parseLetter(letter('b', 'built', { summary: 'safe\u202eexe.txt' })).summary, 'safe\u27e8U+202E\u27e9exe.txt', 'direction controls are shown, not obeyed');
    assert.equal(m.parseCommit({ sha: 'HEAD' }), null);
    assert.equal(m.parseCommit(commit(HEAD, 'x', { revertable: 'yes' })).revertable, false);
    assert.equal(m.parseTool({ name: 'a/b', head: HEAD }), null);
    await assert.rejects(() => m.fetchHistory('..'), /invalid_tool/);
    await assert.rejects(() => m.revertCommit('disk-report', 'HEAD~1', HEAD, 'key-12345678'), /invalid_sha/);
    await assert.rejects(() => m.replyToLetter('..', 'x', 'key-12345678'), /invalid_letter/);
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
    assert.ok(!d.q('[data-letter-reply]'), 'no reply where the server cannot deliver one');
    await d.click(d.q('[data-letter="l1"] [data-letter-change]'));
    assert.equal(d.w.location.hash, `#/agents/missions/disk-report/${HEAD}`);
  });
  await withDom(server, { hash: '#/agents/missions' }, async (d) => {
    await mountPage(d);
    assert.ok(d.q('[data-missions-unavailable]'), 'a 404 is "not offered", not an error');
    assert.ok(!d.q('[data-missions-error]'));
  });
});

test('a reply goes to the server, which steers the run or starts a follow-up; a retry keeps its key', async () => {
  const letters = [letter('live', 'repaired', { canReply: true }), letter('old', 'built', { canReply: true })];
  let lose = true;
  const over = (p) => {
    if (p === '/api/missions/letters/live/reply') {
      if (lose) { lose = false; return new Response('gateway', { status: 502 }); }
      return { delivered: 'steered', runId: 'run-1' };
    }
    if (p === '/api/missions/letters/old/reply') return { delivered: 'task', runId: 'run-2' };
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
    await send('live', 'use TB instead');
    assert.equal(d.q('[data-letter="live"] [data-reply-note]').getAttribute('data-reply-note'), 'err');
    assert.equal(d.q('[data-letter="live"] input').value, 'use TB instead', 'nothing is lost');
    await send('live', 'use TB instead');
    const [first, again] = posts(d, '/api/missions/letters/live/reply').map((r) => r.body);
    assert.deepEqual(again, first, 'the same words are the same request');
    assert.match(first.key, /^[A-Za-z0-9-]{8,64}$/);
    assert.equal(d.q('[data-letter="live"] input').value, '');
    assert.equal(d.q('[data-letter="live"] [data-reply-note]').getAttribute('data-reply-note'), 'steered');
    await send('old', '  add a total  ');
    assert.equal(posts(d, '/api/missions/letters/old/reply')[0].body.text, 'add a total');
    const note = d.q('[data-letter="old"] [data-reply-note="task"]');
    assert.ok(note.textContent.startsWith('Started a follow-up task.'));
    assert.equal(note.querySelector('a').getAttribute('href'), '#/agents/tasks/run-2');
    await d.click(d.q('[data-letter="old"] [data-letter-reply-close]'));
    assert.ok(!d.q('[data-letter="old"] form'));
  });
});

test('a refused reply says why and keeps the words', async () => {
  const cases = [['busy', 'Another agent run'], ['paused', 'Agents are paused'], ['cap', 'token limit'], ['reply_pending', 'Check Tasks'], ['not_repliable', "can't take a reply"], ['unavailable', 'available right now'], ['bad_request', 'Could not send']];
  for (const [code, words] of cases) {
    const over = (p) => (p.endsWith('/reply') ? new Response(JSON.stringify({ error: 'a sentence', code }), { status: 409 }) : undefined);
    await withDom(server, { hash: '#/agents/missions', handler: backend({ letters: [letter('l1', 'built', { canReply: true })], over }).handler }, async (d) => {
      await mountPage(d);
      await d.click(d.q('[data-letter-reply]'));
      await d.setValue(d.q('[data-letter="l1"] input'), 'try again');
      await d.click(d.q('[data-letter-send]'));
      await d.settle(100);
      const note = d.q('[data-reply-note="err"]');
      assert.ok(note.textContent.includes(words), `${code}: ${note.textContent}`);
      assert.equal(d.q('[data-letter="l1"] input').value, 'try again');
    });
  }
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
    assert.ok(!d.q(`[data-revert="${FIRST}"]`), 'the first version cannot be undone');
    const pre = drawer().querySelector('pre');
    assert.ok(pre.textContent.includes('<img src=x'), 'the patch is shown as text');
    assert.ok(!drawer().querySelector('img'));
    assert.deepEqual([...pre.querySelectorAll('span.d')].map((n) => n.textContent.trim()), ['-old line']);
    assert.equal(pre.querySelectorAll('span.a').length, 1);
    assert.equal(d.q(`[data-revert="${HEAD}"]`).getAttribute('aria-label'), `Undo this change: Skip sleeping drives (${HEAD.slice(0, 7)})`);
    assert.equal(d.q(`[data-revert="${MID}"]`).getAttribute('aria-label'), `Undo this change: Show GB (${MID.slice(0, 7)})`);
    await d.click(d.q(`[data-revert="${HEAD}"]`));
    assert.equal(posts(d, '/api/missions/tools/disk-report/revert').length, 0, 'the first press only asks');
    await d.click(d.q(`[data-commit="${HEAD}"] [data-revert-no]`));
    assert.ok(!d.q('[data-revert-confirm]'));
    await d.click(d.q(`[data-revert="${HEAD}"]`));
    await d.click(d.q(`[data-commit="${HEAD}"] [data-revert-yes]`));
    await d.settle(150);
    const [sent] = posts(d, '/api/missions/tools/disk-report/revert').map((r) => r.body);
    assert.deepEqual([sent.sha, sent.expectHead], [HEAD, HEAD]);
    assert.match(sent.key, /^[A-Za-z0-9-]{8,64}$/);
    assert.equal(d.q(`[data-commit="${HEAD}"] [data-revert-note="ok"]`).textContent, `Undone in ${UNDONE.slice(0, 7)}.`, 'the result is on the row it was asked for');
    assert.ok(!d.q(`[data-revert="${HEAD}"]`), 'an undone change is not offered again');
    assert.equal(d.qa('[data-commit]')[0].getAttribute('data-commit'), UNDONE, 'the history is read again');
  });
});

async function undoNow(d, id) {
  await d.click(d.q(`[data-revert="${id}"]`));
  await d.click(d.q(`[data-commit="${id}"] [data-revert-yes]`));
  await d.settle(150);
}

test('a refused undo says why on its row, reads the history again and changes nothing', async () => {
  for (const [code, words] of [['head_moved', 'changed while you were looking'], ['revert_conflict', 'later changes build on it'], ['already_reverted', 'already undone'], ['tool_busy', 'agent is working'], ['not_revertable', 'first version and merges'], ['unavailable', 'available right now'], ['bad_request', "Couldn't undo"]]) {
    const over = (p) => (p.endsWith('/revert') ? new Response(JSON.stringify({ error: 'a sentence', code }), { status: 409 }) : undefined);
    await withDom(server, { hash: '#/agents/missions/disk-report', handler: backend({ over }).handler }, async (d) => {
      await mountPage(d, { tool: 'disk-report' });
      const reads = () => d.requests.filter((r) => r.url.startsWith('/api/missions/tools/disk-report/commits?')).length;
      const before = reads();
      await undoNow(d, MID);
      const note = d.q(`[data-commit="${MID}"] [data-revert-note="err"]`);
      assert.ok(note.textContent.includes(words), `${code}: ${note.textContent}`);
      assert.equal(reads(), before + 1, `${code}: the list is read again`);
      assert.equal(d.qa('[data-commit]').length, 3);
    });
  }
});

test('a commit the server says is undone shows that instead of an undo button', async () => {
  const api = backend();
  api.world.commits[1].revertedBy = UNDONE;
  await withDom(server, { hash: '#/agents/missions/disk-report', handler: api.handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report' });
    assert.ok(!d.q(`[data-revert="${MID}"]`));
    assert.equal(d.q(`[data-commit="${MID}"] [data-commit-undone]`).textContent, `Undone in ${UNDONE.slice(0, 7)}.`);
  });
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
    await undoNow(d, FIRST);
    assert.ok(d.q(`[data-commit="${FIRST}"]`), 'undoing a commit from an older page leaves it in the list');
  });
});

test('older letters stay when the newest page is read again, and a page with a gap starts over', async () => {
  await withDom(server, {}, async (d) => {
    const { mergeLetters } = await d.ssr('/src/v2/surfaces/Missions.tsx');
    const at = (id, n) => ({ ...letter(id, 'built'), at: n });
    const old = { letters: [at('b', 2), at('a', 1)], next: null, tools: [] };
    assert.deepEqual(mergeLetters(old, [at('c', 3), at('b', 2)], 'c2').letters.map((l) => l.id), ['c', 'b', 'a']);
    assert.deepEqual(mergeLetters(old, [at('z', 9), at('y', 8)], 'c8'), { letters: [at('z', 9), at('y', 8)], next: 'c8' });
  });
});

test('Agents offers the page only while the server lists the switch', async () => {
  for (const { flag, role, on } of [{ flag: false, role: 'admin', on: false }, { flag: true, role: 'admin', on: true }, { flag: true, role: 'member', on: false }]) {
    const over = (p) => {
      if (p === '/api/features') return { flags: { agents: true, ...(flag ? { agentMissions: true } : {}) } };
      return undefined;
    };
    await withDom(server, { role, hash: '#/agents/missions', handler: backend({ over }).handler }, async (d) => {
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
      assert.equal(d.requests.some((r) => r.url.startsWith('/api/missions')), on, on ? 'the page reads its routes' : 'switched off or a member: nothing is asked');
    });
  }
});

const refuse = (code, status = 409) => new Response(JSON.stringify({ error: 'a sentence', code }), { status });
const reverts = (d) => posts(d, '/api/missions/tools/disk-report/revert').map((r) => r.body);

/** The page reads its newest letters again, as it does when the tab is looked at. */
async function refresh(d) {
  d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
  await d.settle(100);
}

/** An answer the test lets go of when it chooses. */
function held() {
  let release;
  const promise = new Promise((resolve) => { release = resolve; });
  return { promise, release };
}

/** Each undo adds its own commit, and undoing an undo makes the first change live again. */
function applyRevert(world, id) {
  const target = world.commits.find((c) => c.sha === id);
  const made = sha(target.reverts ? 'e' : 'd');
  target.revertedBy = made;
  if (target.reverts) world.commits.find((c) => c.sha === target.reverts).revertedBy = null;
  world.commits.unshift(commit(made, `Undo: ${target.message}`, { reverts: id }));
  return { head: made, revertSha: made };
}

test('a change whose undo was undone is live again', async () => {
  const over = (p, method, body, u, world) => (p.endsWith('/revert') ? applyRevert(world, body.sha) : undefined);
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report' });
    await undoNow(d, MID);
    assert.ok(d.q(`[data-commit="${MID}"] [data-revert-note="ok"]`));
    await undoNow(d, UNDONE);
    assert.ok(!d.q(`[data-commit="${MID}"] [data-commit-undone]`));
    assert.ok(d.q(`[data-revert="${MID}"]`), 'it can be undone again');
    await undoNow(d, MID);
    const keys = reverts(d).filter((b) => b.sha === MID).map((b) => b.key);
    assert.notEqual(keys[0], keys[1], 'a second undo of the same change is a new request');
  });
});

test('an undo retried after a lost answer keeps its key', async () => {
  let lose = true;
  const over = (p) => {
    if (!p.endsWith('/revert') || !lose) return undefined;
    lose = false;
    return new Response('gateway', { status: 502 });
  };
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report' });
    await undoNow(d, MID);
    assert.ok(d.q(`[data-commit="${MID}"] [data-revert-note="err"]`));
    await undoNow(d, MID);
    const [first, again] = reverts(d);
    assert.equal(again.key, first.key);
  });
});

test('a lost answer for an undo that happened leaves no error, and its key is finished with', async () => {
  let lose = true;
  const over = (p, method, body, u, world) => {
    if (!p.endsWith('/revert')) return undefined;
    const done = applyRevert(world, body.sha);
    if (!lose) return done;
    lose = false;
    return new Response('gateway', { status: 502 });
  };
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report' });
    await undoNow(d, MID);
    assert.ok(!d.q(`[data-commit="${MID}"] [data-revert-note]`), 'the list shows it undone');
    assert.equal(d.q(`[data-commit="${MID}"] [data-commit-undone]`).textContent, `Undone in ${UNDONE.slice(0, 7)}.`);
    await undoNow(d, UNDONE);
    await undoNow(d, MID);
    const keys = reverts(d).filter((b) => b.sha === MID).map((b) => b.key);
    assert.notEqual(keys[0], keys[1]);
  });
});

test('a key the server says belongs to something else is replaced, for undo and for reply', async () => {
  let undoRefused = false;
  let replyRefused = false;
  const over = (p) => {
    if (p.endsWith('/revert') && !undoRefused) { undoRefused = true; return refuse('key_reused', 400); }
    if (p.endsWith('/reply')) {
      if (replyRefused) return { delivered: 'steered', runId: 'run-1' };
      replyRefused = true;
      return refuse('key_reused', 400);
    }
    return undefined;
  };
  const letters = [letter('l1', 'built', { canReply: true })];
  await withDom(server, { handler: backend({ letters, over }).handler }, async (d) => {
    await mountPage(d);
    await d.click(d.q('[data-letter-reply]'));
    await d.setValue(d.q('[data-letter="l1"] input'), 'again');
    for (let i = 0; i < 2; i++) { await d.click(d.q('[data-letter-send]')); await d.settle(100); }
    const [a, b] = posts(d, '/api/missions/letters/l1/reply').map((r) => r.body.key);
    assert.notEqual(a, b);
  });
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report' });
    await undoNow(d, MID);
    await undoNow(d, MID);
    const [a, b] = reverts(d).map((r) => r.key);
    assert.notEqual(a, b);
  });
});

test('a reply in flight is not sent a second time', async () => {
  const answer = held();
  const over = (p) => (p.endsWith('/reply') ? answer.promise : undefined);
  await withDom(server, { handler: backend({ letters: [letter('l1', 'built', { canReply: true })], over }).handler }, async (d) => {
    await mountPage(d);
    await d.click(d.q('[data-letter-reply]'));
    await d.setValue(d.q('[data-letter="l1"] input'), 'once');
    const submit = async () => {
      await d.React.act(async () => { d.q('[data-letter-reply-form]').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    };
    await submit();
    await submit();
    assert.equal(posts(d, '/api/missions/letters/l1/reply').length, 1);
    answer.release({ delivered: 'steered', runId: 'run-1' });
    await d.settle(100);
  });
});

test('a refresh that closes a letter to replies keeps typed words, the error and the sent note', async () => {
  let closed = false;
  const over = (p) => {
    if (p === '/api/missions/letters') return { letters: [letter('typed', 'built', { canReply: !closed }), letter('sent', 'built', { canReply: !closed }), letter('untouched', 'built', { canReply: !closed })], next: null };
    if (p === '/api/missions/letters/typed/reply') return refuse('not_repliable');
    if (p === '/api/missions/letters/sent/reply') return { delivered: 'task', runId: 'run-2' };
    return undefined;
  };
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d);
    for (const id of ['typed', 'sent']) {
      await d.click(d.q(`[data-letter="${id}"] [data-letter-reply]`));
      await d.setValue(d.q(`[data-letter="${id}"] input`), 'my words');
    }
    await d.click(d.q('[data-letter="sent"] [data-letter-send]'));
    await d.settle(100);
    await d.click(d.q('[data-letter="sent"] [data-letter-reply-close]'));
    closed = true;
    await refresh(d);
    assert.ok(!d.q('[data-letter="untouched"] [data-letter-reply]'));
    assert.ok(!d.q('[data-letter="sent"] [data-letter-reply]'), 'nothing left to say there');
    assert.ok(d.q('[data-letter="sent"] [data-reply-note="task"]'));
    assert.equal(d.q('[data-letter="typed"] input').value, 'my words');
    await d.click(d.q('[data-letter="typed"] [data-letter-send]'));
    await d.settle(100);
    await refresh(d);
    assert.ok(d.q('[data-letter="typed"] [data-reply-note="err"]'));
    await d.click(d.q('[data-letter="typed"] [data-letter-reply-close]'));
    assert.ok(d.q('[data-letter="typed"] [data-letter-reply]'), 'closed with words in it, it can be opened again');
  });
});

test('if the history cannot be read after an undo, the change still shows as undone', async () => {
  let broken = false;
  const over = (p) => {
    if (p.endsWith('/revert')) { broken = true; return undefined; }
    if (broken && p === '/api/missions/tools/disk-report/commits') return new Response('gateway', { status: 502 });
    return undefined;
  };
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report' });
    await undoNow(d, MID);
    await d.click(d.q(`[data-revert="${HEAD}"]`));
    assert.equal(d.q(`[data-commit="${MID}"] [data-commit-undone]`).textContent, `Undone in ${UNDONE.slice(0, 7)}.`);
    assert.ok(!d.q(`[data-revert="${MID}"]`));
  });
});

test('an older page of letters that arrives after the list started over is dropped', async () => {
  const older = held();
  let restarted = false;
  const over = (p, method, body, u) => {
    if (p !== '/api/missions/letters') return undefined;
    if (u.searchParams.get('cursor') === 'c1') return older.promise;
    return restarted ? { letters: [letter('new', 'built')], next: 'c9' } : { letters: [letter('first', 'built')], next: 'c1' };
  };
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d);
    await d.click(d.q('[data-letters-older]'));
    restarted = true;
    await refresh(d);
    older.release({ letters: [letter('stale', 'built')], next: null });
    await d.settle(100);
    assert.deepEqual(d.qa('[data-letter]').map((n) => n.getAttribute('data-letter')), ['new']);
    assert.ok(d.q('[data-letters-older]'), 'the new list keeps its own cursor');
  });
});

test('an older page of commits that arrives after the history was read again is dropped', async () => {
  const older = held();
  const over = (p, method, body, u, world) => {
    if (p !== '/api/missions/tools/disk-report/commits') return undefined;
    if (u.searchParams.get('before')) return older.promise;
    return { tool: 'disk-report', head: world.commits[0].sha, lastGood: null, commits: world.commits, next: FIRST };
  };
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report' });
    await d.click(d.q('[data-commits-older]'));
    await undoNow(d, MID);
    older.release({ tool: 'disk-report', head: HEAD, lastGood: null, commits: [commit(sha('f'), 'Stale')], next: null });
    await d.settle(100);
    assert.ok(!d.q(`[data-commit="${sha('f')}"]`));
    assert.ok(d.q('[data-commits-older]'));
  });
});

test('a changed line that starts with ++ or -- keeps its colour', async () => {
  const patch = '--- a/report.py\n+++ b/report.py\n@@ -1 +1 @@\n---flag\n+++count\n same';
  const over = (p) => (p.startsWith('/api/missions/tools/disk-report/commits/') ? { sha: HEAD, files: [{ path: 'report.py', status: 'modified', additions: 1, deletions: 1, patch, truncated: false }] } : undefined);
  await withDom(server, { handler: backend({ over }).handler }, async (d) => {
    await mountPage(d, { tool: 'disk-report', sha: HEAD });
    assert.deepEqual(d.qa('pre span.d').map((n) => n.textContent.trim()), ['---flag']);
    assert.deepEqual(d.qa('pre span.a').map((n) => n.textContent.trim()), ['+++count']);
  });
});

test('a linked commit is scrolled into view once', async () => {
  await withDom(server, { handler: backend().handler }, async (d) => {
    const seen = [];
    d.w.HTMLElement.prototype.scrollIntoView = function scrollIntoView() { if (this.hasAttribute('data-commit')) seen.push(this.getAttribute('data-commit')); };
    await mountPage(d, { tool: 'disk-report', sha: MID });
    assert.deepEqual(seen, [MID]);
    await undoNow(d, HEAD);
    assert.deepEqual(seen, [MID], 'reading the history again does not move the list');
  });
});
