'use strict';
// The native Workflows page against a stand-in for /api/flows: run, read the steps, edit, delete.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const ID = 'a'.repeat(32);
const RUN = 'b'.repeat(32);

function backend() {
  const state = { flows: [flow()], runs: [], saved: null };
  function flow() {
    return { id: ID, name: 'Ask the model', description: 'One question.', enabled: true, inputs: [{ name: 'q', label: 'Your question', default: 'hi' }], steps: [{ id: 'ask', name: 'Ask', kind: 'model' }], lastRun: null };
  }
  const run = { id: RUN, workflowId: ID, trigger: 'manual', state: 'succeeded', output: 'Hello.', error: null, createdAt: 1_797_000_000_000, endedAt: 1_797_000_001_000 };
  const handler = (rel, method, body) => {
    const path = rel.split('?')[0];
    if (path === '/api/flows' && method === 'GET') return { flows: state.flows };
    if (path === '/api/flows' && method === 'POST') { state.saved = body.definition; return json({ id: ID }, 201); }
    if (path === '/api/flows/runs') return { runs: state.runs };
    if (path === `/api/flows/${ID}/run`) { state.ran = body; state.runs = [run]; return json({ runId: RUN }, 202); }
    if (path === `/api/flows/runs/${RUN}`) return { run, steps: [{ stepId: 'ask', name: 'Ask', kind: 'model', state: 'succeeded', attempts: 1, startedAt: 1, endedAt: 2, output: '<b>Hello.</b>', error: null }] };
    if (path === `/api/flows/${ID}` && method === 'GET') return { definition: { name: 'Ask the model', steps: [] } };
    if (path === `/api/flows/${ID}` && method === 'PUT') return json({ error: 'A workflow needs at least one step.' }, 400);
    if (path === `/api/flows/${ID}` && method === 'DELETE') { state.flows = []; state.runs = []; return { deleted: true }; }
    return undefined;
  };
  return { state, handler };
}

async function open(d) {
  const { NativeWorkflowsSurface } = await d.ssr('/src/v2/surfaces/NativeWorkflows.tsx');
  await d.mount(d.React.createElement(NativeWorkflowsSurface));
  await d.waitFor(() => d.q('[data-flow-row]'), { what: 'the workflow row' });
}

test('running asks for the inputs, then shows each step’s result as plain text', async () => {
  const { state, handler } = backend();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-run]'));
    const input = d.q('[data-flow-inputs] input');
    assert.equal(input.value, 'hi', 'the default is filled in');
    await d.setValue(input, 'why');
    await d.click(d.q('[data-flow-inputs] button[type="submit"]'));
    await d.waitFor(() => d.q('[data-flow-step="ask"]'), { what: 'the step result' });
    assert.deepEqual(state.ran.input, { q: 'why' });
    assert.equal(typeof state.ran.timezone, 'string');
    assert.match(d.q('[data-flow-step="ask"]').textContent, /Done/);
    assert.equal(d.q('[data-flow-step="ask"] pre').textContent, '<b>Hello.</b>', 'output is text, never markup');
    assert.match(d.q('[data-run-state="succeeded"]').textContent, /Done/);
  });
});

test('the editor keeps the server’s refusal on screen, and deleting asks first', async () => {
  const { handler } = backend();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-edit]'));
    await d.waitFor(() => d.q('[data-flows-editor] textarea'), { what: 'the editor' });
    await d.click(d.q('[data-flows-save]'));
    await d.waitFor(() => d.q('[data-flows-editor-error]'), { what: 'the refusal' });
    assert.match(d.q('[data-flows-editor-error]').textContent, /at least one step/);
    await d.setValue(d.q('[data-flows-editor] textarea'), 'not json');
    await d.click(d.q('[data-flows-save]'));
    assert.match(d.q('[data-flows-editor-error]').textContent, /not valid JSON/);
  });
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-delete]'));
    await d.waitFor(() => d.q('[data-flows-delete-confirm]'), { what: 'the confirmation' });
    assert.ok(!d.requests.some((r) => r.method === 'DELETE'), 'nothing is deleted before the person confirms');
    await d.click(d.q('[data-flows-delete-confirm]'));
    await d.waitFor(() => d.q('[data-flows-empty]'), { what: 'the empty list' });
  });
});

test('a new workflow starts from an example the server can check, and a member is told why not', async () => {
  const { state, handler } = backend();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flows-new]'));
    await d.waitFor(() => d.q('[data-flows-editor] textarea'), { what: 'the editor' });
    await d.click(d.q('[data-flows-save]'));
    await d.waitFor(() => state.saved, { what: 'the save' });
    assert.deepEqual(state.saved.steps.map((s) => s.kind), ['system_check', 'notify']);
  });
  await withDom(server, { handler: () => json({ error: 'Administrator access required.' }, 403) }, async (d) => {
    const { NativeWorkflowsSurface } = await d.ssr('/src/v2/surfaces/NativeWorkflows.tsx');
    await d.mount(d.React.createElement(NativeWorkflowsSurface));
    await d.waitFor(() => d.q('[data-flows-error="403"]'), { what: 'the refusal' });
    assert.equal(d.q('[data-flows-list]'), null);
  });
});

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const runOf = (state) => ({ id: RUN, workflowId: ID, trigger: 'manual', state, output: null, error: null, createdAt: 1_797_000_000_000, endedAt: null });

test('stopping asks first, sends one request, and a run that had just ended is not an error', async () => {
  const { state, handler } = backend();
  state.runs = [runOf('running')];
  let answer;
  const held = new Promise((resolve) => { answer = resolve; });
  const stopping = async (rel, method, body) => {
    if (rel === `/api/flows/runs/${RUN}/cancel`) { await held; return json({ error: 'That run is not going any more.' }, 409); }
    return handler(rel, method, body);
  };
  await withDom(server, { handler: stopping }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-run-stop]'));
    await d.waitFor(() => d.q('[data-flows-stop-confirm]'), { what: 'the question' });
    const cancels = () => d.requests.filter((r) => r.url.endsWith('/cancel')).length;
    assert.equal(cancels(), 0, 'nothing is stopped before the person confirms');
    await d.click(d.q('[data-flows-stop-confirm]'));
    await d.waitFor(() => d.q('[data-flow-run-stop]')?.disabled, { what: 'the button held' });
    answer();
    await d.settle(100);
    assert.equal(cancels(), 1);
    assert.equal(d.q('[data-flows-notice]'), null);
  });
});

test('a server slower than the poll interval still shows the run finishing', async () => {
  const { state, handler } = backend();
  let reads = 0;
  const slow = async (rel, method, body) => {
    if (rel.startsWith('/api/flows/runs?')) state.runs = [runOf(reads++ === 0 ? 'running' : 'succeeded')];
    const answer = handler(rel, method, body);
    await sleep(2300);
    return answer;
  };
  await withDom(server, { handler: slow }, async (d) => {
    await open(d);
    await d.waitFor(() => d.q('[data-run-state="succeeded"]'), { timeout: 20000, what: 'the finished run' });
  });
});

test('typed JSON is not dropped without asking, or changed by a save that is still going', async () => {
  const { handler } = backend();
  let answer;
  const held = new Promise((resolve) => { answer = resolve; });
  const saving = async (rel, method, body) => {
    if (rel === `/api/flows/${ID}` && method === 'PUT') { await held; return json({ error: 'A workflow needs at least one step.' }, 400); }
    return handler(rel, method, body);
  };
  await withDom(server, { handler: saving }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-edit]'));
    await d.waitFor(() => d.q('[data-flows-editor] textarea'), { what: 'the editor' });
    const box = () => d.q('[data-flows-editor] textarea');
    const escape = () => d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    await d.setValue(box(), '{"name":"mine"}');
    await escape();
    await d.waitFor(() => d.q('[data-flows-discard]'), { what: 'the question' });
    await d.click(d.q('[data-flows-keep]'));
    assert.equal(box().value, '{"name":"mine"}');
    await d.click(d.q('[data-flows-save]'));
    assert.equal(box().readOnly, true);
    await escape();
    assert.ok(box(), 'the editor stays while it saves');
    answer();
    await d.waitFor(() => d.q('[data-flows-editor-error]'), { what: 'the refusal' });
    assert.equal(box().value, '{"name":"mine"}', 'a failed save keeps the text');
    await d.click(d.q('[data-flows-cancel]'));
    await d.click(d.q('[data-flows-discard]'));
    await d.waitFor(() => !d.q('[data-flows-editor]'), { what: 'the editor closed' });
  });
});

test('without the live switch the Workflows route asks for no workflows, whatever was cached', async () => {
  const off = async (rel) => {
    if (rel === '/api/features') { await sleep(200); return { flags: {} }; }
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/workflows', handler: off }, async (d) => {
    d.w.localStorage.setItem('noevia:feature-flags', JSON.stringify({ nativeWorkflows: true }));
    const { WorkflowsRoute } = await d.ssr('/src/v2/shell/AppShell.tsx');
    await d.mount(d.React.createElement(WorkflowsRoute));
    await d.waitFor(() => d.q('[data-workflows-off]'), { what: 'the explanation' });
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/flows')), []);
  });
});
