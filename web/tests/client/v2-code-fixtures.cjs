'use strict';
// Synthetic code-harness records shared by the Code tab, pipeline and header-banner tests.
const { json } = require('./v2-dom-harness.cjs');

const task = (over = {}) => ({ id: 't1', status: 'running', stage: 'Working', error: null, createdAt: 1000, updatedAt: 61000, task: 'Fix the failing test', branch: 'task/fix', capabilities: ['read_repository', 'edit_file'], steps: [{ id: 's1', title: 'Read the repository', status: 'done' }], plan: null, assistantOutput: { text: 'Looking at the code', truncated: false }, approval: null, meta: null, identityHash: null, result: null, ...over });
const APPROVAL = { id: 'a1', action: 'execute_command', title: 'Run the tests', kind: 'command', command: 'npm test', paths: [], reason: 'To check the change', arguments: { cwd: '/repo' }, diff: null };
const TESTS_FAIL = { passed: false, exitCode: 1, signal: null, timedOut: false, headSha: '1111111aaaa', durationMs: 3200, tail: '1 failing', truncated: false };
const TESTS_PASS = { passed: true, exitCode: 0, signal: null, timedOut: false, headSha: '2222222cccc', durationMs: 5400, tail: '<b>12 passing</b>', truncated: true };
const REVIEW = { status: 'completed', reviewer: 'planner', baseSha: '0000000bbbb', headSha: '2222222cccc', verdict: 'approve', summary: 'Looks right', findings: [{ severity: 'minor', file: 'a.js', message: 'Rename x' }, { severity: 'blocker', message: 'Missing test' }] };
const AUDIT = { revision: 2, headSha: '2222222cccc', overall: 'incomplete', checks: [{ name: 'tests-measured', status: 'pass' }, { name: 'nothing-unresolved', status: 'fail', detail: 'One gap is left.' }], writeUp: { summary: 'Almost there', gaps: ['Docs not updated'], evidence: [{ source: 'npm test', note: '12 passing' }] } };
const PIPELINE_APPROVAL = (over = {}) => ({
  id: 'ap9', action: 'review_change', title: 'Accept', kind: 'review', command: '', paths: [], reason: '', arguments: { branch: 'task/fix', baseSha: '0000000bbbb', headSha: '2222222cccc', files: ['a.js', 'b.js'] }, diff: null,
  review: REVIEW, verdict: { verdict: 'approve', summary: 'Looks right', findings: 2 }, audit: AUDIT,
  evidence: { revision: 2, headSha: '2222222cccc', planHash: 'hhhhhhhhhhhhhhhh', tests: TESTS_PASS, completeness: null }, merge: { into: 'main', from: 'task/fix', to: '2222222cccc' }, mergeWithheld: null, ...over,
});
const pipelineTask = (over = {}) => task({
  id: 't9', status: 'waiting_approval', task: 'Fix the login bug', lifecycle: 'reviewing', revision: { n: 2, headSha: '2222222cccc', planHash: 'hhhhhhhhhhhhhhhh', at: 9000 },
  createdAt: 1000, updatedAt: 12000,
  stages: [{ from: null, to: 'planned', revision: 1, at: 1000 }, { from: 'planned', to: 'implementing', revision: 1, at: 2000 }, { from: 'implementing', to: 'verifying', revision: 1, at: 5000 }, { from: 'verifying', to: 'reviewing', revision: 2, at: 9000 }],
  pipeline: { maxLoops: 3, merge: true,
    plan: { revision: 1, planHash: 'h', plan: { goal: 'Fix the login bug', steps: [{ n: 1, do: 'Find the failing check', done_when: 'The test fails for the right reason' }], constraints: ['Do not touch the database'] } },
    evidence: [{ revision: 1, headSha: '1111111aaaa', baseSha: '0000000bbbb', planHash: 'hhhhhhhhhhhhhhhh', tests: TESTS_FAIL, review: null, completeness: null },
      { revision: 2, headSha: '2222222cccc', baseSha: '0000000bbbb', planHash: 'hhhhhhhhhhhhhhhh', tests: TESTS_PASS, review: { verdict: 'approve', summary: 'Looks right', findings: REVIEW.findings }, completeness: null }],
    audit: AUDIT },
  approval: PIPELINE_APPROVAL(), review: REVIEW, ...over,
});

/** An in-memory code harness for /api/projects/p1/code (and the task routes). */
/** A plan with all ten fields the server asks of every plan (code-pipeline planner.rs `ARTIFACT_KEYS`). */
const PLAN = { goal: 'GOAL', context: ['CONTEXT'], constraints: ['CONSTRAINT'], investigation: ['INVESTIGATE'], steps: [{ n: 1, do: 'STEP', done_when: 'STEPDONE' }], capabilities: ['network'], approval_boundaries: ['BOUNDARY'], verification: ['VERIFY'], completion: 'COMPLETION', non_goals: ['NONGOAL'] };
const PLAN_CARD = (plan = PLAN) => ({ id: 'pl1', action: 'approve_plan', title: 'Approve the plan', kind: 'plan', command: '', paths: [], reason: '', arguments: { planHash: 'h', goal: plan?.goal, steps: ['STEP'] }, diff: null, plan });
/** A finished change whose lines are all there. */
const LINES = { available: true, baseSha: 'a', headSha: 'b', truncated: false, files: [{ path: 'a.js', patch: 'diff --git a/a.js b/a.js\n@@ -1 +1 @@\n-old\n+new', truncated: false }] };
function codeServer(over = {}) {
  const c = { repositories: [{ id: 'api' }, { id: 'web' }], capabilities: ['read_repository', 'edit_file', 'execute_command', 'network', 'install_dependency', 'delete', 'git_push'], defaultCapabilities: ['read_repository', 'edit_file'],
    harnesses: [{ id: 'pi', label: 'pi', version: '1.0' }], promptPreparation: [{ id: 'direct', label: 'Direct', available: true, reason: 'x' }, { id: 'planner', label: 'Planner', available: true, reason: 'y' }],
    sandboxed: true, network: true, networkState: 'ready', tasks: [], starts: [], decisions: [], cancels: 0, fail: {}, /** What GET …/changes answers; absent, as on an older server, unless a test sets it. */ changes: undefined, ...over };
  c.routes = (rel, method, body) => {
    if (rel === '/api/projects/p1/code' && method === 'GET') {
      if (c.fail.read) return json({ error: 'boom' }, 500);
      const { repositories, capabilities, defaultCapabilities, harnesses, promptPreparation, sandboxed, network, networkState, tasks } = c;
      return { repositories, capabilities, defaultCapabilities, harnesses, promptPreparation, sandboxed, network, networkState, tasks };
    }
    if (rel === '/api/projects/p1/code' && method === 'POST') {
      c.starts.push(body);
      if (c.fail.start) return json({ error: c.fail.start.error || 'Stub: HTTP 500 /api/projects/p1/code' }, c.fail.start.status);
      c.tasks = [task({ id: 't1', task: body.prompt })]; return { taskId: 't1', branch: 'task/fix' };
    }
    if (/^\/api\/projects\/p1\/code\/[^/]+\/changes$/.test(rel)) {
      // The lines of the commit the question names, as the server sends them; a test that wants another commit's names it.
      const asked = c.tasks.find((t) => rel.includes(`/${t.id}/`))?.approval?.arguments?.headSha;
      return Promise.resolve(typeof c.changes === 'function' ? c.changes() : c.changes).then((x) => (x?.headSha === 'b' && asked ? { ...x, headSha: asked } : x));
    }
    const m = /^\/api\/projects\/p1\/code\/([^/]+)(?:\/(approve|cancel))?$/.exec(rel);
    if (m && m[2] === 'approve') {
      c.decisions.push(body);
      if (c.fail.decide) return json({ error: 'Made-up words of the server.', ...(c.fail.decide.code ? { code: c.fail.decide.code } : {}) }, c.fail.decide.status ?? c.fail.decide);
      c.tasks = c.tasks.map((t) => (t.id === m[1] ? { ...t, status: 'completed', approval: null } : t)); return { ok: true };
    }
    if (m && m[2] === 'cancel') { c.cancels++; c.tasks = c.tasks.map((t) => (t.id === m[1] ? { ...t, status: 'cancelled', approval: null } : t)); return c.tasks.find((t) => t.id === m[1]); }
    if (m && !m[2]) return c.tasks.find((t) => t.id === m[1]);
    return undefined;
  };
  return c;
}
module.exports = { task, APPROVAL, TESTS_FAIL, TESTS_PASS, REVIEW, AUDIT, PIPELINE_APPROVAL, pipelineTask, LINES, PLAN, PLAN_CARD, codeServer };
