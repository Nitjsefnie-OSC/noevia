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
    ['the lines of another commit than the question names', { ...LINES, headSha: '3333333dddd' }, ['Decline', 'Try again'], /could not be read/],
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
  const STAYS = 'This work is kept on its own copy. The next task starts without it, unless you merged it yourself.';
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

// What the server really writes at the start of every task (code-harness executor.rs), also of one that then does nothing.
const CONFIG = { id: 'harness.config', title: 'Pin the harness configuration', status: 'completed' };
const NOTHING = { steps: [CONFIG], assistantOutput: null, meta: null, result: null };
const NEVER = 'The task ended before it began.';
const SAID = 'The engine was busy with something else. Try again in a moment.';

test('a task that ended without a step or a word never "made no changes": it ended before it began, in Code, in chat, and where a reviewer asks about nothing', async () => {
  const none = { available: false, code: 'no_change' };
  const open = (over, fn, changes = none) => openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ ...NOTHING, status: 'completed', ...over })], changes }).routes }, fn);
  for (const [over, changes] of [[{}, none], [{}, undefined], [{ status: 'failed', error: null }, none], [{ review: { status: 'failed', reviewer: 'planner', code: 'no_change', reason: 'The task made no changes.' }, result: { review: { reviewed: false, verdict: null, accepted: false, decision: 'deny', headSha: null } } }, none]]) {
    await open(over, async (d) => {
      assert.equal(d.q('[data-never-began]').textContent, NEVER, JSON.stringify(over));
      assert.doesNotMatch(d.text(), /no changes|changed no files|no change to accept|Finished/, JSON.stringify(over));
    }, changes);
  }
  // One he stopped himself may have been thinking: that it changed no files is all that is known.
  await open({ status: 'cancelled' }, async (d) => { assert.ok(!d.q('[data-never-began]')); assert.match(d.text(), /This task changed no files\./); });
  // One that did something and changed nothing still says that, and lines that are there count as work.
  await open({ assistantOutput: { text: 'All is well.', truncated: false } }, async (d) => { assert.ok(!d.q('[data-never-began]')); assert.match(d.text(), /This task changed no files\./); });
  await open({}, async (d) => { assert.ok(!d.q('[data-never-began]')); assert.ok(d.q('[data-work-lies]')); }, LINES);
  const asks = { id: 'r1', action: 'review_change', title: 'Accept', kind: 'review', command: '', paths: [], reason: '', arguments: { baseSha: 'same', headSha: 'same' }, diff: null, review: { status: 'failed', reviewer: 'planner', code: 'no_change' } };
  await open({ status: 'waiting_approval', approval: asks }, async (d) => {
    assert.deepEqual([d.question().title, d.question().answers], [NEVER, ['Close']]);
    assert.doesNotMatch(d.text(), /made no changes|no change to accept/);
  });
  for (const over of [{ status: 'waiting_approval', approval: asks }, { status: 'completed', approval: null }]) {
    const t = task({ ...NOTHING, ...over });
    await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel) => (rel === '/api/projects/p1/code/t1' ? t : rel === '/api/features' ? { flags: FLAGS } : undefined) }, async (d) => {
      const { TaskCard } = await d.ssr('/src/v2/components/TaskCard.tsx');
      await d.mount(d.React.createElement(TaskCard, { task: { projectId: 'p1', taskId: 't1', repository: 'web' }, onRetry() {}, disabled: false }));
      await d.settle(150);
      assert.ok(d.text().includes(NEVER), over.status);
      assert.doesNotMatch(d.text(), /made no changes/);
    });
  }
});

test('what the server notes for itself is no step of the assistant: not on the page, not in chat; its own steps are', async () => {
  const mixed = task({ status: 'completed', steps: [CONFIG, { id: 'executor.guard', title: 'Tool-call guard', status: 'completed' }, { id: 's1', title: 'Read the notes', status: 'completed' }], result: { tools: 1 } });
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [mixed] }).routes }, async (d) => {
    assert.deepEqual(d.qa('.code-did li').map((x) => x.textContent), ['Read the notes']);
    assert.doesNotMatch(d.text(), /Pin the harness|guard/);
  });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel) => (rel === '/api/projects/p1/code/t1' ? mixed : rel === '/api/features' ? { flags: FLAGS } : undefined) }, async (d) => {
    const { TaskCard } = await d.ssr('/src/v2/components/TaskCard.tsx');
    await d.mount(d.React.createElement(TaskCard, { task: { projectId: 'p1', taskId: 't1', repository: 'web' }, onRetry() {}, disabled: false })); await d.settle(150);
    assert.match(d.text(), /Read the notes/); assert.doesNotMatch(d.text(), /Pin the harness|guard/);
  });
});

test('a task whose words nobody knows has no bubble: neither "Task" nor its branch is put into his mouth', async () => {
  for (const branch of [null, 'noevia/task-1']) await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ ...NOTHING, task: null, branch, status: 'failed', error: null })] }).routes }, async (d) => {
    assert.ok(!d.q('.code-said'), String(branch));
    assert.ok(d.q('h1').textContent, 'the page still has a name');
  });
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task()] }).routes }, async (d) => assert.equal(d.q('.code-said').textContent, 'Fix the failing test'));
});

test('he is said to have found a change all right only if there was one: an old record that holds his yes to nothing', async () => {
  const said = { status: 'completed', review: { status: 'failed', reviewer: 'planner', code: 'no_change', reason: 'The task made no commits.' }, result: { tools: 2, review: { reviewed: false, verdict: null, accepted: true, decision: 'approve', headSha: null } } };
  for (const [review, changes] of [[said.review, undefined], [{ ...said.review, code: undefined }, { available: false, code: 'no_change' }]]) {
    await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ ...said, review })], changes }).routes }, async (d) => {
      assert.doesNotMatch(d.text(), /all right/);
      assert.match(d.text(), /There was no change to accept\./);
    });
  }
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ ...said, review: { status: 'completed', reviewer: 'planner', verdict: 'approve', summary: 'Good', findings: [] } })], changes: LINES }).routes }, async (d) => assert.match(d.text(), /You said this change is all right\./));
});

test('a task the server ended with a sentence: it stands there as it came, and Try again starts the same once more, in one press', async () => {
  const WHAT = 'textarea[aria-label="What the task should do"]';
  const long = `Plan the beds. ${'Mind the frost. '.repeat(20)}`.trim();
  const again = (d) => d.q('[data-again] button');
  const c = codeServer({ changes: { available: false, code: 'no_change' } });
  const fails = () => { c.tasks = c.tasks.map((x) => ({ ...x, ...NOTHING, task: x.task?.slice(0, 120) ?? long.slice(0, 120), status: 'failed', error: SAID })); };
  await openCode(server, { flags: FLAGS, routes: c.routes, folder: 'web' }, async (d) => {
    await d.open('may'); await d.press('Run commands'); await d.shut('may');
    await d.setValue(d.q(WHAT), long); await d.click(d.button('Start task')); await d.settle(100);
    fails(); await d.goTo('#/code/new'); await d.goTo(`#/code/p1/${c.tasks[0].id}`); await d.settle(100);
    assert.ok(d.qa('[role="alert"]').some((x) => x.textContent === SAID), 'as it came');
    assert.doesNotMatch(d.text(), /changed no files|made no changes/);
    assert.equal(again(d).textContent, 'Try again');
    await d.click(again(d)); await d.settle(150);
    assert.equal(c.starts.length, 2);
    assert.deepEqual(c.starts[1], c.starts[0], 'words, folder, permissions, all of it');
    assert.equal(c.starts[1].prompt, long);
  });
});

test('Try again: a way out is named on the button and never kept on the device; where only the words are known they go to the box; where not even those, there is none', async () => {
  const WHAT = 'textarea[aria-label="What the task should do"]';
  const { forgetStarts } = await server.ssrLoadModule('/src/v2/data/code-again.ts');
  const c = codeServer();
  let kept;
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.open('may'); await d.press('Reach the network'); await d.setValue(d.q('input[aria-label="Sites it may reach"]'), 'pypi.org'); await d.shut('may');
    await d.setValue(d.q(WHAT), 'Fetch it'); await d.click(d.button('Start task')); await d.settle(100);
    c.tasks = c.tasks.map((x) => ({ ...x, ...NOTHING, task: 'Fetch it', status: 'failed', error: SAID })); await d.goTo('#/code/new'); await d.goTo(`#/code/p1/${c.tasks[0].id}`); await d.settle(100);
    assert.equal(d.q('[data-again="start"] button').textContent, 'Try again · network: pypi.org');
    kept = { ...d.w.localStorage };
    assert.doesNotMatch(JSON.stringify(kept), /pypi|"network"|\\"network/);
  });
  forgetStarts();
  const seed = (d) => { for (const [k, v] of Object.entries(kept)) d.w.localStorage.setItem(k, v); };
  await openCode(server, { flags: FLAGS, routes: c.routes, seed, task: c.tasks[0].id }, async (d) => {
    assert.ok(!d.q('[data-again="start"]'), 'not without the way out it had, unsaid');
    await d.click(d.q('[data-again="box"] button')); await d.settle(100);
    assert.equal(d.w.location.hash, '#/code/new');
    assert.equal(d.q(WHAT).value, 'Fetch it');
    assert.equal(c.starts.length, 1, 'nothing is started');
  });
  const bare = (over) => codeServer({ tasks: [task({ id: 'other', ...NOTHING, status: 'failed', error: SAID, ...over })] }).routes;
  await openCode(server, { flags: FLAGS, routes: bare({ task: 'Short words' }), task: 'other' }, async (d) => assert.ok(d.q('[data-again="box"]'), 'started elsewhere: the server has all the words'));
  await openCode(server, { flags: FLAGS, routes: bare({ task: 'x'.repeat(120) }), task: 'other' }, async (d) => assert.ok(!d.q('[data-again]'), 'only the start of the message is known'));
  await openCode(server, { flags: FLAGS, routes: bare({ status: 'completed', error: null, task: 'Done well', assistantOutput: { text: 'Done.', truncated: false } }), task: 'other' }, async (d) => assert.ok(!d.q('[data-again]'), 'one that worked'));
  await openCode(server, { role: 'member', flags: FLAGS, routes: bare({ task: 'Short words' }), task: 'other' }, async (d) => assert.ok(!d.q('[data-again]'), 'a member starts nothing'));
});

test('words put back in the box are listed under the task\'s own project, not the one used last', async () => {
  const two = ['Kitchen', 'Garage'].map((name, i) => ({ id: `p${i + 1}`, name, goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 }));
  const c = codeServer({ tasks: [task({ ...NOTHING, task: 'Short words', status: 'failed', error: SAID })] });
  const routes = (rel, m, b) => c.routes(rel.replace('/projects/p2/', '/projects/p1/'), m, b);
  await openCode(server, { flags: FLAGS, projects: two, routes, task: 't1', seed: (d) => d.w.localStorage.setItem('noevia.v2.codeProject', '"p2"') }, async (d) => {
    await d.click(d.q('[data-again="box"] button')); await d.settle(150);
    assert.equal(d.q('textarea[aria-label="What the task should do"]').value, 'Short words');
    assert.equal(d.q('[data-start-under]').textContent, 'Listed under: Kitchen');
  });
});

test('Try again after the page was loaded anew: the last five starts are kept for the account, the words with the drafts; another account and a sign-out leave nothing of them', async () => {
  const WHAT = 'textarea[aria-label="What the task should do"]';
  const long = `Plan the beds. ${'Mind the frost. '.repeat(20)}`.trim();
  const { forgetStarts } = await server.ssrLoadModule('/src/v2/data/code-again.ts');
  const { keepStart, keptStart } = await server.ssrLoadModule('/src/v2/data/code-kept-starts.ts');
  const { clearAllDrafts } = await server.ssrLoadModule('/src/shared/chat-drafts.ts');
  const c = codeServer();
  let kept;
  await openCode(server, { flags: FLAGS, routes: c.routes, folder: 'web' }, async (d) => {
    await d.open('may'); await d.press('Run commands'); await d.shut('may');
    await d.setValue(d.q(WHAT), long); await d.click(d.button('Start task')); await d.settle(100);
    c.tasks = [{ ...c.tasks[0], ...NOTHING, task: long.slice(0, 120), status: 'failed', error: SAID }];
    kept = { ...d.w.localStorage };
  });
  forgetStarts();
  const seed = (d) => { for (const [k, v] of Object.entries(kept)) d.w.localStorage.setItem(k, v); };
  await openCode(server, { flags: FLAGS, routes: c.routes, folder: '', seed, task: 't1' }, async (d) => {
    await d.click(d.q('[data-again="start"] button')); await d.settle(150);
    assert.deepEqual(c.starts[1], c.starts[0]);
    const body = { repository: 'api', prompt: 'words', capabilities: ['read_repository'], domains: [] };
    for (let i = 0; i < 6; i++) keepStart('u1', `k${i}`, { ...body, prompt: `words ${i}` });
    assert.deepEqual([0, 1, 5].map((i) => keptStart('u1', `k${i}`)?.body.prompt), [undefined, 'words 1', 'words 5'], 'five, no more');
    assert.doesNotMatch(d.w.localStorage.getItem('noevia:chat-drafts'), /words 0|Plan the beds/, 'the words of an older one go too');
    assert.equal(keptStart('someone-else', 'k5'), null);
    clearAllDrafts();
    assert.equal(keptStart('u1', 'k5'), null, 'signed out');
  });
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

test('a task his answer woke: the server\'s numbered notes are no steps of the assistant either; a name that only begins like them is', async () => {
  const { ownSteps } = await server.ssrLoadModule('/src/v2/lib/task-model.ts');
  const ids = ['harness.config', 'harness.config.2', 'harness.config.13', 'executor.guard', 'harness.config.x', 'harness.configs', 'my.harness.config.2', 's1'];
  assert.deepEqual(ownSteps({ steps: ids.map((id) => ({ id, title: id, status: 'completed' })) }).map((s) => s.id), ['harness.config.x', 'harness.configs', 'my.harness.config.2', 's1']);
  const woken = task({ status: 'running', steps: [CONFIG, { id: 's1', title: 'Read the repository', status: 'completed' }, { ...CONFIG, id: 'harness.config.2' }] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [woken] }).routes }, async (d) => { assert.match(d.text(), /Read the repository/); assert.doesNotMatch(d.text(), /Pin the harness/); });
});
