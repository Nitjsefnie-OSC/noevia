'use strict';
// C27 leftovers / D9: the pipeline cards of a planned and audited coding task: the stage strip, the evidence for a revision, the plan, the audit, the
// reviewer's findings, and the accept card (what accepting does, merge or not, why a merge is withheld). Pure rules are tested directly; the cards are
// rendered in the Code tab and in the chat's task card. jsdom through Vite SSR (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { openCode } = require('./v2-project-world.cjs');
const { task, pipelineTask, PIPELINE_APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const FLAGS = { codeHarness: true };
const model = () => server.ssrLoadModule('/src/v2/lib/pipeline-model.ts');

test('stage strip: the stages in order, each marked done, current or not reached, with the time spent; blocked appears only when it happened', async () => {
  const { stageStrip, formatSpan } = await model();
  const strip = stageStrip(pipelineTask());
  assert.deepEqual(strip.map((s) => `${s.stage}:${s.state}`), ['planned:done', 'implementing:done', 'verifying:done', 'reviewing:current', 'changes_requested:pending', 'merged:pending']);
  assert.equal(strip[0].time, '1 s');
  assert.equal(strip[3].time, '3 s');
  assert.equal(stageStrip(task()), null, 'a task with no pipeline has no strip');
  const blocked = stageStrip(pipelineTask({ lifecycle: 'blocked', stages: [{ from: null, to: 'planned', revision: 1, at: 1000 }, { from: 'planned', to: 'blocked', revision: 1, at: 3000, reason: 'x' }] }));
  assert.equal(blocked[blocked.length - 1].stage, 'blocked');
  assert.equal(formatSpan(0), 'under 1 s');
  assert.equal(formatSpan(184000), '3 min 4 s');
  assert.equal(formatSpan(7500000), '2 h 5 min');
});

test('words: tests, checks, severity, accept labels and withheld reasons are plain and never carry the server\'s own text', async () => {
  const m = await model();
  assert.deepEqual(m.testsLine(null), { verdict: 'Not run', passed: null, detail: '' });
  assert.equal(m.testsLine({ passed: false, timedOut: true, exitCode: null, durationMs: 1000 }).verdict, 'Timed out');
  assert.equal(m.testsLine({ passed: false, timedOut: false, exitCode: 2, durationMs: 1000 }).detail, 'exit code 2 · 1 s');
  assert.equal(m.checkName('tests-measured'), 'Tests were run and measured');
  assert.equal(m.checkName('some-new-check'), 'some new check');
  assert.equal(m.acceptLabel(PIPELINE_APPROVAL()), 'Accept and merge into main');
  assert.equal(m.acceptLabel(PIPELINE_APPROVAL({ merge: null })), 'Accept without merging');
  assert.equal(m.acceptLabel({ action: 'review_change', arguments: {} }), 'Accept the change', 'a reviewed task that is not a pipeline task');
  assert.match(m.withheldText({ code: 'base_moved', reason: 'ref moved at /srv/x:12' }), /base branch has moved on/);
  assert.equal(m.withheldText({ code: 'weird', reason: 'ENOENT /srv/x:12' }), 'Merging is not offered for this change.');
  assert.match(m.acceptSentence(PIPELINE_APPROVAL()), /moves main forward to 2222222, the reviewed commit of task\/fix/);
  assert.match(m.acceptSentence(PIPELINE_APPROVAL({ merge: null })), /Nothing is merged\./);
  const plan = m.planView({ plan: { goal: 'G', steps: [{ do: 'one', done_when: 'x' }, { nope: 1 }], constraints: ['c', 4] } });
  assert.deepEqual(plan, { goal: 'G', steps: [{ text: 'one', doneWhen: 'x' }], constraints: ['c'] });
  assert.equal(m.planView(null), null);
  assert.equal(m.planView({}), null);
});

test('a pipeline task in the Code tab: strip, evidence for the current revision with the test output as text, the plan, the audit with its gaps, and earlier revisions', async () => {
  const c = codeServer({ tasks: [pipelineTask({ status: 'completed', approval: null })] });
  await openCode(server, { flags: FLAGS, task: 't9', routes: c.routes }, async (d) => {
    const strip = d.q('ol[aria-label="Stages of this task"]');
    assert.ok(strip);
    assert.equal(strip.querySelector('[aria-current="step"]').textContent.replace(/, current.*/, '').trim().startsWith('Being reviewed'), true);
    const ev = d.q('section[aria-label="Evidence for revision 2"]');
    assert.match(ev.textContent, /Evidence for revision r2/);
    assert.match(ev.textContent, /Latest commit2222222/);
    assert.match(ev.textContent, /Passed · exit code 0 · 5 s/);
    assert.match(ev.textContent, /The reviewer suggests accepting this change: Looks right/);
    assert.match(ev.textContent, /Completeness checks/);
    const out = ev.querySelector('pre[aria-label="Test output"]');
    assert.equal(out.textContent, '<b>12 passing</b>', 'the output is shown as text, not as markup');
    assert.equal(out.querySelector('b'), null);
    assert.match(ev.textContent, /Only the last part of the output is kept/);
    const text = d.q('[data-task-id="t9"]').textContent;
    assert.match(text, /The plan/);
    assert.match(text, /Goal: Fix the login bug/);
    assert.match(text, /Find the failing check/);
    assert.match(text, /Done when: The test fails for the right reason/);
    assert.match(text, /Do not touch the database/);
    assert.match(text, /The audit/);
    assert.match(text, /Incomplete · revision r2/);
    assert.match(text, /Almost there/);
    assert.match(text, /Docs not updated/);
    assert.match(text, /npm test: 12 passing/);
    assert.match(text, /Nothing left unresolved/);
    assert.match(text, /Earlier revisions \(1\)/);
    assert.match(text, /Revision r1/);
    assert.match(text, /Failed · exit code 1 · 3 s/);
  });
});

test('the accept card of a pipeline task: the reviewer\'s findings by severity, what accepting does, the audit and evidence, and Accept and merge / Decline', async () => {
  const c = codeServer({ tasks: [pipelineTask()] });
  await openCode(server, { flags: FLAGS, task: 't9', routes: c.routes }, async (d) => {
    const card = d.q('[role="group"][aria-label="Accept the finished change"]');
    assert.ok(card);
    assert.match(card.textContent, /Accept the finished change/);
    const findings = [...card.querySelectorAll('ul[aria-label="What the reviewer found"] li')].map((li) => li.textContent);
    assert.deepEqual(findings, ['Minor · a.js: Rename x', 'Blocker: Missing test']);
    assert.match(card.textContent, /Accepting moves main forward to 2222222, the reviewed commit of task\/fix/);
    assert.match(card.textContent, /Changed files2/);
    assert.match(card.textContent, /Audit.*Incomplete — Almost there/);
    assert.match(card.textContent, /Evidencer2 · 2222222 · Passed/);
    assert.deepEqual([...card.querySelectorAll(':scope > div button')].map((b) => b.textContent), ['Accept and merge into main', 'Decline']);
    assert.equal(d.byText('button', 'Allow for this task'), undefined, 'no standing answer on an accept card');
    assert.match(card.textContent, /verdict is advice/);
    await d.click(d.button('Accept and merge into main'));
    await d.settle(150);
    assert.deepEqual(c.decisions, [{ decision: 'approve', approvalId: 'ap9' }]);
  });
});

test('a withheld merge says why, in words: failing checks are listed when the audit is incomplete; the button becomes Accept without merging', async () => {
  const withheld = PIPELINE_APPROVAL({ merge: null, mergeWithheld: { code: 'audit_incomplete', reason: 'raw server reason' } });
  const c = codeServer({ tasks: [pipelineTask({ approval: withheld })] });
  await openCode(server, { flags: FLAGS, task: 't9', routes: c.routes }, async (d) => {
    const why = d.q('[role="group"][aria-label="Why merging is not offered"]');
    assert.match(why.textContent, /Nothing left unresolved: fail/);
    assert.doesNotMatch(why.textContent, /raw server reason/);
    assert.ok(d.button('Accept without merging'));
    assert.match(d.q('[role="group"][aria-label="Accept the finished change"]').textContent, /Nothing is merged\./);
  });
  const moved = PIPELINE_APPROVAL({ merge: null, mergeWithheld: { code: 'base_moved', reason: 'ENOENT /srv/x:3' } });
  await openCode(server, { flags: FLAGS, task: 't9', routes: codeServer({ tasks: [pipelineTask({ approval: moved })] }).routes }, async (d) => {
    const why = d.q('[role="group"][aria-label="Why merging is not offered"]');
    assert.match(why.textContent, /base branch has moved on/);
    assert.doesNotMatch(why.textContent, /ENOENT/);
  });
});

test('an unreviewed change, a task with no commits, and a proposed plan each get their own card', async () => {
  const plain = { id: 'r1', action: 'review_change', title: 'Accept', kind: 'review', command: '', paths: [], reason: '', arguments: { branch: 'task/x', baseSha: 'a1', headSha: 'b2' }, diff: null, review: { status: 'failed', reviewer: 'planner', reason: 'The reviewer did not answer.' } };
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'waiting_approval', approval: plain })] }).routes }, async (d) => {
    const card = d.q('[role="group"][aria-label="Accept the finished change"]');
    assert.match(card.textContent, /Not reviewed: The reviewer did not answer\./);
    assert.ok(d.button('Accept the change'), 'a reviewed task that is not a pipeline task keeps the plain label');
  });
  const none = { ...plain, arguments: { baseSha: 'same', headSha: 'same' }, review: { status: 'failed', reviewer: 'planner', code: 'no_change' } };
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'waiting_approval', approval: none })] }).routes }, async (d) => {
    assert.match(d.text(), /nothing to accept/);
    assert.deepEqual(d.qa('[role="group"][aria-label="Accept the finished change"] button').map((b) => b.textContent), ['Close']);
  });
  const proposal = { id: 'pl1', action: 'approve_plan', title: 'Plan', kind: 'plan', command: '', paths: [], reason: '', arguments: { goal: 'x' }, diff: null, plan: { goal: 'Ship the fix', steps: [{ do: 'Write a failing test', done_when: 'It fails' }], constraints: ['Keep it small'] } };
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'waiting_approval', approval: proposal })] }).routes }, async (d) => {
    const card = d.q('[role="group"][aria-label="Approve the plan"]');
    assert.match(card.textContent, /Goal: Ship the fix/);
    assert.match(card.textContent, /Write a failing test/);
    assert.match(card.textContent, /Keep it small/);
    assert.deepEqual([...card.querySelectorAll(':scope > div button')].map((b) => b.textContent), ['Approve the plan', 'Decline']);
  });
});

test('the same cards show in the chat: a pipeline task started from Task mode shows its strip and accept card', async () => {
  const t = pipelineTask();
  const handler = (rel, method) => {
    if (rel === '/api/features') return { flags: FLAGS };
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/projects/p1/code/t9' && method === 'GET') return t;
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    const { TaskCard } = await d.ssr('/src/v2/components/TaskCard.tsx');
    await d.mount(d.React.createElement(TaskCard, { task: { projectId: 'p1', taskId: 't9', repository: 'web' }, onRetry() {}, disabled: false }));
    await d.settle(150);
    assert.ok(d.q('ol[aria-label="Stages of this task"]'));
    assert.ok(d.q('section[aria-label="Evidence for revision 2"]'));
    assert.match(d.q('[role="group"][aria-label="Accept the finished change"]').textContent, /Accept and merge into main/);
    assert.deepEqual([...d.qa('ul[aria-label="What the reviewer found"] li')].map((li) => li.textContent), ['Minor · a.js: Rename x', 'Blocker: Missing test']);
  });
});
