'use strict';
// 6A / PR #3796 F2: verify-before-retrying copy passes plainError and surfaces on Code, Browser,
// Chat TaskCard, and interrupted Agent runs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const TOOL_REASON = 'The server restarted after external tool activity; verify before retrying.';
const APPROVAL_REASON = 'The server restarted while waiting for approval; verify before retrying.';

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('plainError preserves NEEDS_RECONCILE_*_REASON sentences verbatim', async () => {
  const { plainError } = await server.ssrLoadModule('/src/v2/lib/errors.ts');
  assert.equal(plainError(new Error(TOOL_REASON), 'fallback'), TOOL_REASON);
  assert.equal(plainError(new Error(APPROVAL_REASON), 'fallback'), APPROVAL_REASON);
});

test('Code and Browser taskProblem surface verify-before-retrying from error and needsReconcile fallback', async () => {
  const code = await server.ssrLoadModule('/src/v2/lib/code-tab-model.ts');
  const browser = await server.ssrLoadModule('/src/v2/lib/browser-model.ts');

  const baseCode = {
    id: 't1', status: 'interrupted', stage: null, error: TOOL_REASON, needsReconcile: true,
    createdAt: 1, updatedAt: 2, task: 'Deploy', branch: 'task/x', capabilities: [],
    steps: [], plan: null, assistantOutput: null, approval: null, meta: null, identityHash: null, result: null,
  };
  assert.equal(code.taskProblem(baseCode), TOOL_REASON);
  assert.match(code.taskProblem({ ...baseCode, error: null, needsReconcile: true }), /verify before retrying/i);
  assert.match(code.taskProblem({ ...baseCode, error: 'raw_code', needsReconcile: true }), /verify before retrying/i);
  assert.equal(code.taskProblem({ ...baseCode, error: null, needsReconcile: false }), '');

  const baseBrowser = {
    id: 'b1', status: 'interrupted', stage: null, error: APPROVAL_REASON, needsReconcile: true,
    createdAt: 1, updatedAt: 2, domains: ['example.org'], capabilities: [], steps: [], approval: null, result: null,
  };
  assert.equal(browser.taskProblem(baseBrowser), APPROVAL_REASON);
  assert.match(browser.taskProblem({ ...baseBrowser, error: null, needsReconcile: true }), /verify before retrying/i);
  assert.match(browser.taskProblem({ ...baseBrowser, error: 'raw_code', needsReconcile: true }), /verify before retrying/i);
  assert.equal(browser.taskProblem({ ...baseBrowser, error: null, needsReconcile: false }), '');
});

test('agents-parse preserves needs_reconcile reason on run summary and describes it clearly', async () => {
  await server.ssrLoadModule('/src/v2/i18n/agents/index.ts');
  const ap = await server.ssrLoadModule('/src/v2/data/agents-parse.ts');
  const raw = {
    id: 'r1', title: 'Daily brief', channel: 'brief', state: 'interrupted',
    elapsedMs: 1200, bucket: 'finished', archived: false, reason: 'needs_reconcile',
  };
  const parsed = ap.parseRun(raw);
  assert.equal(parsed.reason, 'needs_reconcile');
  assert.equal(ap.parseRun({ ...raw, reason: 'unknown_code' }).reason, undefined);
  assert.match(ap.describeInterruptedReason('needs_reconcile'), /verify before retrying/i);
  assert.equal(ap.describeInterruptedReason('busy'), null);
});

test('TaskCard and Agents TasksTab render verify-before-retrying guidance', async () => {
  await withDom(server, {
    handler: (rel) => {
      if (rel === '/api/projects/p1/code/t1') {
        return {
          id: 't1', status: 'interrupted', stage: null, error: TOOL_REASON, needsReconcile: true,
          createdAt: 1, updatedAt: 2, task: 'Deploy', branch: 'task/x', capabilities: [],
          steps: [], plan: null, assistantOutput: null, approval: null, meta: null, identityHash: null, result: null,
        };
      }
      return { ok: true };
    },
  }, async (d) => {
    const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
    const { TaskCard } = await d.ssr('/src/v2/components/TaskCard.tsx');
    const { TasksTab } = await d.ssr('/src/v2/surfaces/Agents.tsx');

    await d.mount(d.React.createElement(
      ActiveTasksProvider,
      { enabled: false },
      d.React.createElement(TaskCard, {
        task: { projectId: 'p1', taskId: 't1', repository: 'api' },
        onRetry: () => {},
        disabled: false,
      }),
      d.React.createElement(TasksTab, {
        channels: ['brief'],
        live: true,
        liveRuns: [
          {
            id: 'r-ext',
            title: 'External tool brief',
            channel: 'brief',
            state: 'interrupted',
            elapsed: '4s',
            bucket: 'finished',
            reason: 'needs_reconcile',
            archived: false,
          },
          {
            id: 'r-plain',
            title: 'Plain queued brief',
            channel: 'brief',
            state: 'interrupted',
            elapsed: '0s',
            bucket: 'finished',
            archived: false,
          },
        ],
      }),
    ));
    await d.settle(150);
    // Finished runs sit under "All" (the list opens on Active).
    await d.click(d.qa('button').find((b) => b.textContent.trim() === 'All'));
    await d.settle(100);

    const alert = d.q('[role="alert"]');
    assert.ok(alert, 'TaskCard renders alert for needsReconcile task');
    assert.equal(alert.textContent.trim(), TOOL_REASON);

    const interruptedBadge = d.q('[data-interrupted-reason="needs_reconcile"]');
    assert.ok(interruptedBadge, 'Agents TasksTab renders interrupted reconcile reason');
    assert.match(interruptedBadge.textContent, /verify before retrying/i);
    assert.equal(d.qa('[data-interrupted-reason]').length, 1, 'plain interrupted run has no reconcile warning');
  });
});
