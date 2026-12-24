'use strict';
// #218 (web half): a member reads their own project's code (repository, tasks, status, result, diff, review verdict) and nothing more. Only an
// administrator starts, answers or stops a task. Hiding is cosmetic (the server's 403 is the control), so the request helpers also refuse to send
// start/approve/cancel for anyone who is not an administrator. Who gets the tab at all: v2-code-tab.test.cjs.
// jsdom through Vite SSR against an in-memory harness (not a real browser, and no real task was run). Synthetic names only.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openCode, count } = require('./v2-project-world.cjs');
const { task, APPROVAL, pipelineTask, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const FLAGS = { codeHarness: true };
const LINE = 'Only an administrator can start or answer tasks.';
const EDIT = task({ id: 't2', status: 'waiting_approval', task: 'Tidy the readme', approval: { ...APPROVAL, id: 'a2', action: 'edit_file', title: 'Write notes.md', kind: 'write', command: '', reason: 'To save its notes', diff: { path: 'notes.md', oldText: null, newText: 'hello from the task' } } });
const DONE = task({ id: 't3', status: 'completed', task: 'Rename the helper', approval: null, result: { tools: 3, allowed: 2, refused: 1, denied: 0 } });
const ACT = /^(Start task|Stop this task|Allow once|Decline|Allow for this task|Accept.*|Close)$/;
const writes = (d) => d.requests.filter((r) => /\/code(\/|$)/.test(r.url) && r.method !== 'GET');
/** The member's server: reads answer for their own project (or 403/404 as asked); every write answers 403, as the server does. */
const memberServer = (over = {}, { read = 200 } = {}) => {
  const c = codeServer({ tasks: [EDIT, DONE], ...over });
  const inner = c.routes;
  c.routes = (rel, method, body) => {
    if (/^\/api\/projects\/p1\/code(\/|$)/.test(rel)) {
      if (method !== 'GET') return json({ error: 'Administrator required' }, 403);
      if (read !== 200) return json({ error: read === 404 ? 'project not found' : 'Administrator required' }, read);
    }
    return inner(rel, method, body);
  };
  return c;
};
const clickEverything = async (d) => { for (const b of d.qa('button')) await d.click(b); await d.settle(60); };
const openMember = (c, task, fn) => openCode(server, { role: 'member', flags: FLAGS, task, routes: c.routes }, fn);

test('a member whose own project the server answers reads it: the repository, the tasks, and in a task its status, result and the edit it asks for', async () => {
  const c = memberServer();
  await openMember(c, '', async (d) => {
    assert.match(d.text(), /Repository\s+api, web/);
    assert.equal(d.text().split(LINE).length - 1, 1, 'the one line, once');
    assert.equal(d.byText('p', LINE).tagName, 'P', 'a plain paragraph');
    await d.goTo('#/code/p1/t3');
    assert.match(d.text(), /Finished after 3 tool calls/);
    await d.goTo('#/code/p1/t2');
    assert.match(d.q('[role="group"][aria-label="Changes to notes.md"]').textContent, /hello from the task/, 'the edit is shown');
    assert.match(d.q('[data-task-id="t2"]').textContent, /Change notes\.md\?.*To save its notes/, 'what the task asks to do');
    assert.equal(d.question(), null, 'nothing to answer');
    assert.equal(count(d.requests, /\/changes$/), 0, 'the finished change is an administrator\'s: not asked for');
  });
});

test('the member view has no way to act: no box, no form control, no Start, Stop, Allow, Decline or Accept, and nothing is sent', async () => {
  const c = memberServer({ tasks: [EDIT, DONE, pipelineTask()] });
  for (const id of ['', 't2', 't9']) {
    await openMember(c, id, async (d) => {
      assert.equal(d.qa('textarea, select, input, fieldset, form').length, 0, `${id}: every form control is removed, not hidden`);
      const labels = d.qa('button').map((b) => b.getAttribute('aria-label') || b.textContent.trim());
      assert.deepEqual(labels.filter((l) => ACT.test(l)), [], `${id}: no action button; saw: ${labels.join(' | ')}`);
      if (id === 't9') assert.match(d.text(), /Looks right/, 'the reviewer\'s verdict stays visible');
      assert.doesNotMatch(d.text(), /New task|Start task/);
      await clickEverything(d);
      assert.equal(writes(d).length, 0, `no POST of any kind; saw: ${JSON.stringify(writes(d))}`);
      assert.deepEqual([c.starts.length, c.decisions.length, c.cancels], [0, 0, 0]);
    });
  }
});

test('R4-4: a member with no tasks reads one coherent read-only empty state, never "Describe one below"', async () => {
  await openMember(memberServer({ tasks: [] }), '', async (d) => {
    const empty = await d.waitFor(() => d.byText('p', 'No tasks yet'), { what: 'the empty task list' });
    assert.equal(empty.textContent, 'No tasks yet. When an administrator starts one, it shows here.');
    assert.equal(d.text().split(LINE).length - 1, 1, 'the read-only line, once');
  });
  await openCode(server, { flags: FLAGS, routes: codeServer({ tasks: [] }).routes }, async (d) => {
    const empty = await d.waitFor(() => d.byText('p', 'No tasks yet'), { what: 'the empty task list' });
    assert.match(empty.textContent, /Describe one below/, 'an administrator has the box');
  });
});

test('an administrator has every control and no read-only line', async () => {
  const a = codeServer({ tasks: [EDIT] });
  await openCode(server, { flags: FLAGS, task: 't2', routes: a.routes }, async (d) => {
    assert.equal(d.text().includes(LINE), false);
    assert.ok(d.button('Stop this task…') && d.button('Allow once') && d.button('Decline'), 'the answers');
    await d.goTo('#/code/p1');
    await d.click(d.button('Options'));
    assert.ok(d.q('select[aria-label="Repository"]') && d.q('select[aria-label="Coding assistant"]'));
    assert.ok(d.byText('legend', 'What this task may do'), 'the capability boxes');
  });
});

test('a member whose read answers 403 or 404 gets one plain sentence and none of the server\'s words', async () => {
  for (const read of [403, 404]) {
    await openMember(memberServer({}, { read }), '', async (d) => {
      assert.match(d.text(), /Code isn't available for this project\./, `read ${read}`);
      assert.doesNotMatch(d.text(), /Administrator required|project not found/);
      assert.equal(count(d.requests, /\/code$/, 'GET'), 1, 'one probe');
      assert.equal(writes(d).length, 0);
    });
  }
});

test('the request helpers refuse start, approve and cancel for anyone but an administrator, and send nothing', async () => {
  const sent = [];
  const handler = (rel, method) => { sent.push(`${method} ${rel}`); return { taskId: 't1', branch: 'b', ok: true, id: 't1' }; };
  await withDom(server, { role: 'member', handler }, async (d) => {
    const api = await d.ssr('/src/shared/code/api.ts');
    for (const call of [() => api.startTask('p1', { repository: 'api', prompt: 'x', capabilities: [], domains: [] }), () => api.decideTask('p1', 't1', 'a1', 'approve'), () => api.decideTask('p1', 't1', 'a1', 'deny'), () => api.cancelTask('p1', 't1')]) {
      await assert.rejects(call, (e) => e.status === 403 && e.message === LINE);
    }
    assert.deepEqual(sent, [], 'not one request left the page');
    await api.fetchCode('p1'); // reads are not guarded
    assert.deepEqual(sent, ['GET /api/projects/p1/code']);
  });
  const sentAdmin = [];
  await withDom(server, { role: 'admin', handler: (rel, method) => { sentAdmin.push(`${method} ${rel}`); return { taskId: 't1', branch: 'b', ok: true, id: 't1' }; } }, async (d) => {
    const api = await d.ssr('/src/shared/code/api.ts');
    await api.startTask('p1', { repository: 'api', prompt: 'x', capabilities: [], domains: [] });
    assert.deepEqual(sentAdmin, ['POST /api/projects/p1/code']);
  });
});

test('the read-only line is translated in all nine locales, in plain words, not the English sentence', () => {
  const dir = path.join(__dirname, '../../src/v2/i18n/projects');
  const seen = new Set();
  const files = fs.readdirSync(dir).filter((f) => /^[a-z]{2}-[A-Z]{2}\.ts$/.test(f) && f !== 'en-US.ts'); // en-US takes English from en-GB, key by key
  assert.equal(files.length, 9);
  for (const f of files) {
    const m = /"projects\.code\.onlyAdminActs": "([^"]+)"/.exec(fs.readFileSync(path.join(dir, f), 'utf8'));
    assert.ok(m, `${f} has projects.code.onlyAdminActs`);
    if (f !== 'en-GB.ts') assert.notEqual(m[1], LINE, `${f} is translated`);
    else assert.equal(m[1], LINE);
    seen.add(m[1]);
  }
  assert.equal(seen.size, 9, 'nine different sentences');
});
