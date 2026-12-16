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
