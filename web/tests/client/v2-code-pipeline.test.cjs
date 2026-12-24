'use strict';
// C27 leftovers / D9: the pipeline cards of a planned and audited coding task: the stage strip, the evidence for a revision, the plan, the audit, the
// reviewer's findings, and the accept card (what accepting does, merge or not, why a merge is withheld). Pure rules are tested directly; the cards are
// rendered in the Code tab and in the chat's task card. jsdom through Vite SSR (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openCode, standInView } = require('./v2-project-world.cjs');
const { task, pipelineTask, PIPELINE_APPROVAL, LINES, PLAN, PLAN_CARD, codeServer } = require('./v2-code-fixtures.cjs');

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
  assert.equal(m.acceptLabel(PIPELINE_APPROVAL({ merge: null })), 'It’s all right', 'nothing is taken over, so it is not called accepting');
  assert.equal(m.acceptLabel({ action: 'review_change', arguments: {} }), 'It’s all right', 'a reviewed task that is not a pipeline task');
  assert.match(m.withheldText({ code: 'base_moved', reason: 'ref moved at /srv/x:12' }), /base branch has moved on/);
  assert.equal(m.withheldText({ code: 'weird', reason: 'ENOENT /srv/x:12' }), 'Merging is not offered for this change.');
  assert.match(m.acceptSentence(PIPELINE_APPROVAL()), /moves main forward to 2222222, the reviewed commit of task\/fix/);
  assert.match(m.acceptSentence(PIPELINE_APPROVAL({ merge: null })), /Nothing is merged\./);
  const brief = (plan) => m.planParts(plan).map((p) => [p.field, p.name, ...p.items.map((x) => (x.doneWhen ? `${x.text} / ${x.doneWhen}` : x.text))]);
  assert.deepEqual(brief(PLAN).map((p) => p[1]), [...m.PLAN_FIELDS], 'all ten, in one order');
  // Nothing is left out: an unknown field, another shape, a step with more to it or in another place, an entry that is no text.
  assert.deepEqual(brief({ plan: { steps: [{ do: 'one', done_when: 'x' }, { n: 7, do: 'two' }, { do: 'three', secret: 1 }], goal: 'G', constraints: ['c', 4], completion: ['a'], new_field: { deep: 'D' } }, planHash: 'h' }), [
    ['goal', 'goal', 'G'], ['constraints', 'constraints', 'c', '4'], ['steps', 'steps', 'one / x', '{\n  "n": 7,\n  "do": "two"\n}', '{\n  "do": "three",\n  "secret": 1\n}'], ['completion', 'completion', 'a'],
    [null, 'new_field', '{\n  "deep": "D"\n}'], [null, 'planHash', 'h']]);
  assert.deepEqual(brief({ goal: 'G', context: [], completion: '', non_goals: null }), [['goal', 'goal', 'G']], 'an empty field has no line');
  for (const none of [null, {}, 'x', [], { goal: '' }]) assert.equal(m.isPlan(none), false);
  assert.equal(m.isPlan({ context: ['c'] }), false);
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

test('accepting a pipeline task: the findings by severity, what accepting does, the audit and evidence above the question; Accept and merge or Decline', async () => {
  const c = codeServer({ tasks: [pipelineTask()], changes: LINES });
  await openCode(server, { flags: FLAGS, task: 't9', routes: c.routes }, async (d) => {
    const above = d.q('.code-about');
    assert.deepEqual([...above.querySelectorAll('ul[aria-label="What the reviewer found"] li')].map((li) => li.textContent), ['Minor · a.js: Rename x', 'Blocker: Missing test']);
    assert.match(above.textContent, /Accepting moves main forward to 2222222, the reviewed commit of task\/fix/);
    assert.match(above.textContent, /Changed files2/);
    assert.match(above.textContent, /Audit.*Incomplete — Almost there/);
    assert.match(above.textContent, /Evidencer2 · 2222222 · Passed/);
    assert.deepEqual([d.question().title, d.question().answers], ['Is the finished change all right?', ['Decline', 'Accept and merge into main']], 'no standing answer');
    assert.match(d.question().detail, /verdict is advice/);
    await d.click(d.button('Accept and merge into main'));
    await d.settle(150);
    assert.deepEqual(c.decisions, [{ decision: 'approve', approvalId: 'ap9' }]);
  });
});

test('a finished change is accepted only with all of its lines on the page: not while they are read, not after a failed read, and again once Try again has read them', async () => {
  let answer = () => json({ error: 'x' }, 502); let slow = null;
  const c = codeServer({ tasks: [pipelineTask()], changes: () => slow ?? answer() });
  await openCode(server, { flags: FLAGS, task: 't9', routes: c.routes }, async (d) => {
    assert.deepEqual(d.question().answers, ['Decline', 'Try again']);
    assert.match(d.question().detail, /could not be read, so the change can.t be accepted now/);
    let come; slow = new Promise((done) => { come = done; });
    await d.click(d.q('[data-question-again]')); await d.settle(50);
    assert.deepEqual(d.question().answers, ['Decline', 'Accept and merge into main']);
    assert.equal(d.button('Accept and merge into main').disabled, true, 'while they are read');
    assert.equal(d.button('Decline').disabled, false);
    assert.equal(d.w.document.activeElement, d.q('[data-question]'), 'the focus stays with the question');
    slow = null; await d.act(async () => { come(LINES); }); await d.settle(100);
    assert.equal(d.q('[data-changes] [data-line="add"] .code-text').textContent, 'new', 'the lines are there');
    await d.click(d.button('Accept and merge into main')); await d.settle(100);
    assert.deepEqual(c.decisions, [{ decision: 'approve', approvalId: 'ap9' }]);
  });
  const file = LINES.files[0];
  for (const [why, changes, answers, words] of [
    ['an older server', undefined, ['Decline', 'Try again'], /could not be read/],
    ['nothing to compare', { available: false, code: 'gone' }, ['Decline', 'Try again'], /could not be read/],
    ['no files', { ...LINES, files: [] }, ['Decline', 'Try again'], /could not be read/],
    ['more files than are listed', { ...LINES, truncated: true }, ['Decline'], /Not all of the changed lines/],
    ['a file cut short', { ...LINES, files: [file, { ...file, path: 'b.js', truncated: true }] }, ['Decline'], /Not all of the changed lines/],
    ['nobody says whether it is cut', { ...LINES, truncated: undefined }, ['Decline'], /Not all of the changed lines/],
  ]) {
    const other = codeServer({ tasks: [pipelineTask()], changes });
    await openCode(server, { flags: FLAGS, task: 't9', routes: other.routes }, async (d) => {
      assert.deepEqual(d.question().answers, answers, why);
      assert.match(d.question().detail, words, why);
      await d.click(d.button('Decline')); await d.settle(60);
      assert.deepEqual(other.decisions, [{ decision: 'deny', approvalId: 'ap9' }], why);
    });
  }
});

test('a withheld merge says why, in words; his yes is only noted', async () => {
  const withheld = PIPELINE_APPROVAL({ merge: null, mergeWithheld: { code: 'audit_incomplete', reason: 'raw server reason' } });
  await openCode(server, { flags: FLAGS, task: 't9', routes: codeServer({ tasks: [pipelineTask({ approval: withheld })], changes: LINES }).routes }, async (d) => {
    const why = d.q('[role="group"][aria-label="Why merging is not offered"]');
    assert.match(why.textContent, /Nothing left unresolved: fail/);
    assert.doesNotMatch(why.textContent, /raw server reason/);
    assert.ok(d.button('It’s all right'));
    assert.match(d.text(), /Nothing is merged\./);
  });
  const moved = PIPELINE_APPROVAL({ merge: null, mergeWithheld: { code: 'base_moved', reason: 'ENOENT /srv/x:3' } });
  await openCode(server, { flags: FLAGS, task: 't9', routes: codeServer({ tasks: [pipelineTask({ approval: moved })] }).routes }, async (d) => {
    const why = d.q('[role="group"][aria-label="Why merging is not offered"]');
    assert.match(why.textContent, /base branch has moved on/);
    assert.doesNotMatch(why.textContent, /ENOENT/);
  });
});

test('a finished task says where its work lies: on its own copy, and the next task starts without it; merged, it is in the folder; nothing is said where nobody can tell', async () => {
  const STAYS = 'This work is kept on its own copy. The next task starts without it.';
  const said = (over, changes) => { let text; return openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'completed', result: { tools: 1 }, ...over })], changes }).routes }, async (d) => { text = d.q('[data-work-lies]')?.textContent ?? ''; assert.doesNotMatch(d.text(), /You accepted|saved to|taken over/i); }).then(() => text); };
  const review = (accepted, decision) => ({ review: { status: 'completed', reviewer: 'planner', verdict: 'approve', summary: 'Good', findings: [] }, result: { tools: 1, review: { reviewed: true, verdict: 'approve', accepted, decision, headSha: 'b2' } } });
  assert.equal(await said({}, LINES), STAYS, 'an ordinary task');
  assert.equal(await said({ status: 'cancelled' }, LINES), STAYS, 'one he stopped');
  assert.equal(await said(review(true, 'approve'), LINES), STAYS, 'his yes to the reviewer changes nothing about it');
  assert.equal(await said(review(false, 'deny'), LINES), STAYS);
  assert.equal(await said({ result: { tools: 1, pipeline: true, accepted: true } }, LINES), STAYS, 'a pipeline that did not merge');
  assert.equal(await said({ result: { tools: 1, pipeline: true, accepted: true, merged: true } }, LINES), 'This work is in the folder. The next task starts with it.');
  assert.equal(await said({}, { available: false, code: 'too_large' }), STAYS);
  for (const none of [{ available: false, code: 'no_change' }, { available: false, code: 'not_released' }, undefined]) assert.equal(await said({}, none), '', JSON.stringify(none));
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task()], changes: LINES }).routes }, async (d) => assert.ok(!d.q('[data-work-lies]'), 'not while it works'));
});

test('an unreviewed change, a task with no commits, and a proposed plan each ask their own question', async () => {
  const open = (approval, fn) => openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'waiting_approval', approval })], changes: LINES }).routes }, fn);
  const plain = { id: 'r1', action: 'review_change', title: 'Accept', kind: 'review', command: '', paths: [], reason: '', arguments: { branch: 'task/x', baseSha: 'a1', headSha: 'b2' }, diff: null, review: { status: 'failed', reviewer: 'planner', reason: 'The reviewer did not answer.' } };
  await open(plain, async (d) => {
    assert.match(d.text(), /Not reviewed: The reviewer did not answer\./);
    assert.deepEqual([d.question().title, d.question().answers], ['Is the finished change all right?', ['Decline', 'It’s all right']]);
    assert.equal(d.question().detail, 'Your answer is only noted. The work stays on its own copy, and the next task starts without it.');
    assert.doesNotMatch(d.q('[data-question]').textContent, /accept|saved|done/i, 'no word that says more');
  });
  await open({ ...plain, arguments: { baseSha: 'same', headSha: 'same' }, review: { status: 'failed', reviewer: 'planner', code: 'no_change' } }, async (d) => {
    assert.deepEqual([d.question().title, d.question().answers], ['There was no change to accept.', ['Close']]);
  });
  await open({ id: 'pl1', action: 'approve_plan', title: 'Plan', kind: 'plan', command: '', paths: [], reason: '', arguments: { goal: 'x' }, diff: null, plan: { goal: 'Ship the fix', steps: [{ do: 'Write a failing test', done_when: 'It fails' }], constraints: ['Keep it small'] } }, async (d) => {
    for (const re of [/Goal: Ship the fix/, /Write a failing test/, /Keep it small/]) assert.match(d.text(), re);
    assert.deepEqual([d.question().title, d.question().answers], ['Start with this plan?', ['Decline', 'Approve the plan']]);
  });
});

/** The card of one waiting question in chat. */
async function inChat(approval, fn, inView = true) {
  const t = task({ status: 'waiting_approval', approval });
  const handler = (rel, method) => (rel === '/api/features' ? { flags: FLAGS } : rel === '/api/workspace' ? { projects: [], freeChats: [] } : rel === '/api/projects/p1/code/t1' && method === 'GET' ? t : rel.startsWith('/api/tool-approvals') ? { pending: [] } : undefined);
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    const { reveal, restore } = standInView(d, inView);
    try {
      const { TaskCard } = await d.ssr('/src/v2/components/TaskCard.tsx');
      await d.mount(d.React.createElement(TaskCard, { task: { projectId: 'p1', taskId: 't1', repository: 'web' }, onRetry() {}, disabled: false }));
      await d.settle(150);
      await fn(d, { reveal, button: (name) => d.qa('[data-approval] button').find((x) => x.textContent === name) });
    } finally { restore(); }
  });
}
const FIELDS = [['goal', 'Goal: GOAL'], ['context', 'What it starts fromCONTEXT'], ['constraints', 'Rules to keep toCONSTRAINT'], ['investigation', 'To look into firstINVESTIGATE'], ['steps', 'StepsSTEPDone when: STEPDONE'],
  ['capabilities', 'What it may useReach the network'], ['approval_boundaries', 'Needs your approvalBOUNDARY'], ['verification', 'How it is checkedVERIFY'], ['completion', 'Finished when: COMPLETION'], ['non_goals', 'Not part of this taskNONGOAL']];
const drawn = (d) => d.qa('[role="group"][aria-label="The proposed plan"] [data-plan-field]').map((x) => [x.dataset.planField, x.textContent]);

test('a plan is approved only as it stands there: all ten fields under plain names, an unknown one under its own, its end in view; in Code and in chat', async () => {
  const inCode = (approval, fn, inView = true) => openCode(server, { flags: FLAGS, task: 't1', inView, routes: codeServer({ tasks: [task({ status: 'waiting_approval', approval })] }).routes }, fn);
  const more = PLAN_CARD({ ...PLAN, new_field: ['UNKNOWN'] });
  await inCode(more, async (d) => {
    assert.deepEqual(drawn(d), [...FIELDS, ['new_field', 'new_fieldUNKNOWN']]);
    assert.equal(d.button('Approve the plan').disabled, true, 'until its end was in view');
    assert.ok(d.qa('[data-plan-field]').at(-1).compareDocumentPosition(d.q('[data-action-end]')) & 4, 'which comes after the last field');
    await d.reveal();
    assert.equal(d.button('Approve the plan').disabled, false);
  }, false);
  await inChat(more, async (d, { reveal, button }) => {
    assert.deepEqual(drawn(d), [...FIELDS, ['new_field', 'new_fieldUNKNOWN']]);
    assert.equal(button('Approve the plan').disabled, true);
    assert.ok(d.qa('[data-plan-field]').at(-1).compareDocumentPosition(d.q('[data-action-end]')) & 4);
    await reveal();
    assert.equal(button('Approve the plan').disabled, false);
  }, false);
  // Signs nobody can see, in any field; and markup is text.
  const planted = PLAN_CARD({ ...PLAN, goal: 'a\u202Eb', non_goals: ['<img src=x> c\u200Bd'], steps: [{ n: 1, do: 'run\u001B[8m', done_when: 'x\u2066y' }] });
  for (const place of [inCode, inChat]) await place(planted, async (d) => {
    const text = drawn(d).map((x) => x[1]).join(' ');
    for (const sign of ['a<U+202E>b', 'c<U+200B>d', 'run<U+001B>[8m', 'x<U+2066>y', '<img src=x>']) assert.ok(text.includes(sign), `${sign}: ${text}`);
    assert.equal(d.qa('[data-plan-field] img').length, 0);
  });
  // The plan itself did not come: what the call names of it is shown, and cannot be approved.
  for (const none of [null, {}, { context: ['CONTEXT'] }]) {
    await inCode({ ...PLAN_CARD(), plan: none }, async (d) => { assert.deepEqual(d.question().answers, ['Decline']); assert.match(d.text(), /GOAL/); });
    await inChat({ ...PLAN_CARD(), plan: none }, async (d, { button }) => assert.ok(!button('Approve the plan') && button('Decline')));
  }
});

test('a finished change of more than 400 lines stands open while he is asked, its end after its last line; afterwards it can be folded as before', async () => {
  const patch = (n) => `diff --git a/x b/x\n@@ -0,0 +1,${n} @@\n${Array.from({ length: n }, (_, i) => `+l${i}`).join('\n')}`;
  const changes = { ...LINES, files: ['one.js', 'two.js'].map((path) => ({ path, patch: patch(201), truncated: false })) };
  const c = codeServer({ tasks: [pipelineTask()], changes });
  await openCode(server, { flags: FLAGS, task: 't9', routes: c.routes, inView: false }, async (d) => {
    assert.equal(d.qa('[data-changes] [data-line]').length, 402);
    assert.equal(d.qa('[data-changes] .code-file').length, 0, 'nothing to fold');
    assert.ok(d.qa('[data-changes] [data-line]').at(-1).compareDocumentPosition(d.q('[data-action-end]')) & 4);
    assert.equal(d.qa('[data-action-end]').length, 1);
    assert.equal(d.button('Accept and merge into main').disabled, true);
    assert.match(d.q('[data-question-more]').textContent, /402 lines in all/);
    await d.reveal();
    await d.click(d.button('Accept and merge into main')); await d.settle(60);
    assert.deepEqual(c.decisions, [{ decision: 'approve', approvalId: 'ap9' }]);
  });
  const done = codeServer({ tasks: [pipelineTask({ status: 'completed', approval: null })], changes });
  await openCode(server, { flags: FLAGS, task: 't9', routes: done.routes }, async (d) => {
    assert.deepEqual(d.qa('[data-changes] .code-file').map((x) => x.getAttribute('aria-expanded')), ['false', 'false']);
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
    const card = d.q('[role="group"][aria-label="Check the finished change"]');
    assert.deepEqual([...card.querySelectorAll('button')].map((b) => b.textContent), ['Decline', 'Open in Code'], 'no accept where the changed lines are not');
    assert.match(card.textContent, /The changed lines are in Code\. Open it there to answer/);
    assert.doesNotMatch(card.textContent, /Only your answer accepts/);
    assert.deepEqual([...d.qa('ul[aria-label="What the reviewer found"] li')].map((li) => li.textContent), ['Minor · a.js: Rename x', 'Blocker: Missing test']);
    await d.click(d.byText('button', 'Open in Code'));
    assert.equal(d.w.location.hash, '#/code/p1/t9', 'where the change itself can be read');
  });
});
