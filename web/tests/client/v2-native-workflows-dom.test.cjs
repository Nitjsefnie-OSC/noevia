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
    return { id: ID, name: 'Ask the model', description: 'One question.', enabled: true, inputs: [{ name: 'q', label: 'Your question', default: 'hi' }], steps: [{ id: 'ask', name: 'Ask', kind: 'model' }], lastRun: null, schedule: null, hasHook: false };
  }
  const run = { id: RUN, workflowId: ID, trigger: 'manual', state: 'succeeded', output: 'Hello.', error: null, createdAt: 1_797_000_000_000, endedAt: 1_797_000_001_000 };
  const handler = (rel, method, body) => {
    const path = rel.split('?')[0];
    if (path === '/api/flows' && method === 'GET') return { flows: state.flows };
    if (path === '/api/flows/review') return { definition: body.definition, schedule: body.schedule ? { ...body.schedule, nextRunAt: 1 } : null, outbound: state.reviewed ?? [], digest: 'reviewed' };
    if (path === '/api/flows' && method === 'POST') { state.saved = body.definition; state.sent = body; return json({ id: ID }, 201); }
    if (path === '/api/flows/runs') return { runs: state.runs };
    if (path === `/api/flows/${ID}/schedule`) {
      state.scheduled = body;
      state.flows = [{ ...state.flows[0], schedule: body.cron ? { cron: body.cron, timezone: body.timezone, nextRunAt: 1_797_100_000_000 } : null }];
      return { schedule: state.flows[0].schedule };
    }
    if (path === `/api/flows/${ID}/hook`) {
      const made = method === 'POST';
      state.flows = [{ ...state.flows[0], hasHook: made }];
      return made ? json({ secret: 'nwh_once', path: `/api/flows/hooks/${ID}` }, 201) : { removed: true };
    }
    if (path === `/api/flows/${ID}/enabled`) { state.flows = [{ ...state.flows[0], enabled: body.enabled }]; return { id: ID, enabled: body.enabled }; }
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
    await d.click(d.q('[data-flows-draft-write]'));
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
    // The stand-in still says the run is going, so the button comes back for another try.
    await d.waitFor(() => d.q('[data-flow-run-stop]') && !d.q('[data-flow-run-stop]').disabled, { what: 'the button back' });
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

// The harness's setValue is for text fields; a select answers to `change`.
const choose = (d, el, value) => d.act(async () => {
  Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(el, value);
  el.dispatchEvent(new d.w.Event('change', { bubbles: true }));
});

test('a timetable is saved in this browser’s time zone, and can be switched off', async () => {
  const { state, handler } = backend();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    assert.equal(d.q('[data-flow-enabled]'), null, 'no switch for a workflow that only runs by hand');
    await d.click(d.q('[data-flow-timing]'));
    await d.waitFor(() => d.q('[data-flows-preset]'), { what: 'the dialog' });
    await choose(d, d.q('[data-flows-preset]'), 'weekly');
    await choose(d, d.q('[data-flows-day]'), '5');
    await d.setValue(d.q('[data-flows-time]'), '07:30');
    await d.click(d.q('[data-flows-schedule-save]'));
    await d.waitFor(() => d.q('[data-flows-next]'), { what: 'the next run' });
    assert.equal(state.scheduled.cron, '30 7 * * 5');
    assert.equal(state.scheduled.timezone, Intl.DateTimeFormat().resolvedOptions().timeZone);
    await d.click(d.q('[data-flows-when-close]'));
    await d.click(d.q('[data-flow-enabled]'));
    await d.waitFor(() => d.q('[data-flow-enabled][aria-checked="false"]'), { what: 'the switch off' });
    assert.match(d.q('[data-flow-auto]').textContent, /off/i);
  });
});

test('a web address shows its secret once', async () => {
  const { handler } = backend();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-timing]'));
    await d.waitFor(() => d.q('[data-flows-hook-create]'), { what: 'the dialog' });
    await d.click(d.q('[data-flows-hook-create]'));
    await d.waitFor(() => d.q('[data-flows-hook-remove]'), { what: 'the address' });
    assert.match(d.q('[data-flows-hook-url]').textContent, new RegExp(`/api/flows/hooks/${ID}$`));
    assert.equal(d.q('[data-flows-hook-secret]').textContent, 'Authorization: Bearer nwh_once');
    await d.click(d.q('[data-flows-when-close]'));
    await d.click(d.q('[data-flow-timing]'));
    await d.waitFor(() => d.q('[data-flows-hook-remove]'), { what: 'the dialog again' });
    assert.equal(d.q('[data-flows-hook-secret]'), null, 'the secret is not kept');
    await d.click(d.q('[data-flows-hook-remove]'));
    await d.waitFor(() => !d.q('[data-flows-hook-remove]'), { what: 'the address removed' });
  });
});

test('a saved edit is sent once and closes the editor', async () => {
  const { handler } = backend();
  let sent;
  const saving = async (rel, method, body) => {
    if (rel === `/api/flows/${ID}` && method === 'PUT') { sent = body; return { id: ID }; }
    return handler(rel, method, body);
  };
  await withDom(server, { handler: saving }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-edit]'));
    await d.waitFor(() => d.q('[data-flows-editor] textarea'), { what: 'the editor' });
    await d.setValue(d.q('[data-flows-editor] textarea'), '{"name":"renamed","steps":[]}');
    await d.click(d.q('[data-flows-save]'));
    await d.waitFor(() => !d.q('[data-flows-editor]'), { what: 'the editor closed' });
    assert.deepEqual(sent, { definition: { name: 'renamed', steps: [] }, digest: 'reviewed' });
    assert.equal(d.requests.filter((r) => r.method === 'PUT').length, 1);
  });
});

test('going back with typed text stays on the page and asks', async () => {
  const { handler } = backend();
  await withDom(server, { handler, hash: '#/workflows' }, async (d) => {
    await open(d);
    let routed = 0;
    d.w.addEventListener('hashchange', () => { routed += 1; });
    await d.click(d.q('[data-flow-edit]'));
    await d.waitFor(() => d.q('[data-flows-editor] textarea'), { what: 'the editor' });
    await d.setValue(d.q('[data-flows-editor] textarea'), '{"name":"mine"}');
    await d.act(async () => { d.w.location.hash = '#/chat'; });
    await d.waitFor(() => d.q('[data-flows-discard]'), { what: 'the question' });
    assert.equal(d.w.location.hash, '#/workflows');
    assert.equal(routed, 0, 'the router never saw the change');
    await d.click(d.q('[data-flows-discard]'));
    await d.waitFor(() => !d.q('[data-flows-editor]'), { what: 'the editor closed' });
    await d.act(async () => { d.w.location.hash = '#/chat'; });
    await d.waitFor(() => routed === 1, { what: 'navigation free again' });
  });
});

test('a refused stop is remembered until a list holds that run again', async () => {
  const { state, handler } = backend();
  state.runs = [runOf('running')];
  let hidden = false;
  const refusing = async (rel, method, body) => {
    if (rel === `/api/flows/runs/${RUN}/cancel`) { hidden = true; return json({ error: 'That run is not going any more.' }, 409); }
    if (rel.startsWith('/api/flows/runs?') && hidden) return { runs: [] };
    return handler(rel, method, body);
  };
  await withDom(server, { handler: refusing }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-run-stop]'));
    await d.waitFor(() => d.q('[data-flows-stop-confirm]'), { what: 'the question' });
    await d.click(d.q('[data-flows-stop-confirm]'));
    await d.waitFor(() => !d.q('[data-flow-run-stop]'), { what: 'a list without the run' });
    hidden = false;
    await d.click(d.q('[data-flows-refresh]'));
    await d.waitFor(() => d.q('[data-flow-run-stop]') && !d.q('[data-flow-run-stop]').disabled, { what: 'the button usable again' });
  });
});

test('the web address warns that a caller chooses the inputs, and a removed timetable is said', async () => {
  const { state, handler } = backend();
  state.flows = [{ ...state.flows[0], schedule: { cron: '0 8 * * *', timezone: 'UTC', nextRunAt: null }, enabled: false }];
  const removing = async (rel, method, body) => {
    if (rel === `/api/flows/${ID}/enabled`) return { id: ID, enabled: true, scheduleRemoved: true };
    return handler(rel, method, body);
  };
  await withDom(server, { handler: removing }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flow-enabled]'));
    await d.waitFor(() => d.q('[data-flows-notice]'), { what: 'the notice' });
    assert.match(d.q('[data-flows-notice]').textContent, /timetable/i);
    await d.click(d.q('[data-flow-timing]'));
    await d.waitFor(() => d.q('[data-flows-hook-inputs]'), { what: 'the warning' });
  });
});

const DRAFT = {
  digest: 'drafted',
  definition: {
    name: 'Page points',
    description: 'Reads a page and leaves a note.',
    inputs: [],
    steps: [
      { id: 'fetch', name: 'Read the page', kind: 'http', method: 'GET', url: 'https://example.com/news' },
      { id: 'note', name: 'Leave a note', kind: 'notify', title: '<b>Points</b>', body: '{{steps.fetch}}' },
    ],
  },
  schedule: { cron: '30 7 * * 1-5', timezone: 'Europe/Oslo', nextRunAt: 1_797_100_000_000 },
  outbound: [{ step: 'fetch', name: 'Read the page', method: 'GET', url: 'https://example.com/news?d={{today}}', body: '', destination: { kind: 'host', host: 'example.com' }, sends: [], blocked: null }],
};

function drafting() {
  const { state, handler } = backend();
  const all = (rel, method, body) => {
    if (rel === '/api/flows/draft') { state.asked = body; return state.refuse ? json({ error: state.refuse, reason: state.reason }, 422) : state.draft ?? DRAFT; }
    if (rel === '/api/flows/dry-run') {
      state.tried = body;
      return { state: 'succeeded', error: null, steps: [
        { stepId: 'fetch', name: 'Read the page', kind: 'http', state: 'succeeded', error: null, request: { method: 'GET', url: 'https://example.com/news', body: '' } },
        { stepId: 'note', name: 'Leave a note', kind: 'notify', state: 'succeeded', error: null, needsWeb: true },
      ] };
    }
    return handler(rel, method, body);
  };
  return { state, handler: all };
}

test('a described workflow shows where it sends, can be tried, and is only saved on request', async () => {
  const { state, handler } = drafting();
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flows-new]'));
    assert.ok(d.q('[data-flows-draft-go]').disabled, 'nothing to draft yet');
    await d.setValue(d.q('[data-flows-draft-ask]'), 'Points from the news each weekday');
    await d.click(d.q('[data-flows-draft-go]'));
    await d.waitFor(() => d.q('[data-flows-review]'), { what: 'the draft' });
    assert.equal(state.asked.description, 'Points from the news each weekday');
    assert.equal(d.q('[data-flows-out-url]').textContent, 'https://example.com/news?d=‹today’s date›', 'what is filled in is named, not shown as code');
    assert.equal(d.q('[data-flows-blocked]'), null);
    assert.match(d.q('[data-flows-review-when]').textContent, /Monday to Friday at 07:30\..*Europe\/Oslo/);
    assert.match(d.q('[data-flows-review-steps]').textContent, /<b>Points<\/b>/, 'the draft’s words are text, never markup');
    await d.click(d.q('[data-flows-try]'));
    await d.waitFor(() => d.q('[data-flows-try-result]'), { what: 'the dry run' });
    assert.match(d.q('[data-flows-try-step="fetch"]').textContent, /Not sent: GET https:\/\/example\.com\/news/);
    assert.match(d.q('[data-flows-try-step="note"]').textContent, /Not tried/);
    assert.equal(state.tried.definition.name, 'Page points');
    assert.equal(state.saved, null, 'drafting and trying save nothing');
    await d.click(d.q('[data-flows-review-save]'));
    await d.waitFor(() => state.saved, { what: 'the save' });
    assert.equal(state.saved.name, 'Page points');
    // Saved as shown, in one call, timetable and all.
    assert.equal(state.sent.digest, 'drafted');
    assert.equal(state.sent.schedule.cron, '30 7 * * 1-5');
    assert.equal(state.sent.schedule.timezone, 'Europe/Oslo');
    assert.equal(d.requests.filter((r) => r.url.includes('/review') || r.url.includes('/schedule')).length, 0);
    await d.waitFor(() => !d.q('[data-flows-draft]'), { what: 'the dialog gone' });
    assert.match(d.q('[data-flows-notice]').textContent, /Saved Page points/);
  });
});

test('a refusal stays beside the typed words, and a draft taken to the editor keeps its timetable', async () => {
  const { state, handler } = drafting();
  state.refuse = 'Noevia cannot read email.';
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flows-new]'));
    await d.setValue(d.q('[data-flows-draft-ask]'), 'Read my email');
    await d.click(d.q('[data-flows-draft-go]'));
    await d.waitFor(() => d.q('[data-flows-draft-error]'), { what: 'the refusal' });
    assert.match(d.q('[data-flows-draft-error]').textContent, /cannot read email/);
    assert.equal(d.q('[data-flows-draft-ask]').value, 'Read my email');
    state.refuse = '';
    await d.click(d.q('[data-flows-draft-go]'));
    await d.waitFor(() => d.q('[data-flows-review]'), { what: 'the draft' });
    await d.click(d.q('[data-flows-review-edit]'));
    await d.waitFor(() => d.q('[data-flows-editor] textarea'), { what: 'the editor' });
    assert.ok(d.q('[data-flows-editor-timetable]'));
    // Leaving would lose the draft, so it asks.
    await d.click(d.q('[data-flows-cancel]'));
    await d.waitFor(() => d.q('[data-flows-keep]'), { what: 'the question' });
    await d.click(d.q('[data-flows-keep]'));
    // What it sends is shown again before the edited draft can be saved.
    state.reviewed = DRAFT.outbound;
    await d.click(d.q('[data-flows-save]'));
    await d.waitFor(() => d.q('[data-flows-editor] [data-flows-out]'), { what: 'where it sends' });
    assert.equal(state.saved, null);
    assert.equal(d.q('[data-flows-editor-name]').textContent, 'Page points');
    await d.click(d.q('[data-flows-review-back]'));
    await d.waitFor(() => d.q('[data-flows-editor] textarea'), { what: 'the text again' });
    await d.click(d.q('[data-flows-save]'));
    await d.waitFor(() => d.q('[data-flows-editor] [data-flows-out]'), { what: 'where it sends' });
    await d.click(d.q('[data-flows-save]'));
    await d.waitFor(() => state.saved, { what: 'the save' });
    assert.equal(state.saved.name, 'Page points');
    assert.equal(state.sent.digest, 'reviewed');
    assert.equal(state.sent.schedule.cron, '30 7 * * 1-5');
  });
});

const TAKEN = {
  definition: { ...DRAFT.definition, steps: DRAFT.definition.steps.map((step) => (step.id === 'fetch' ? { ...step, url: '' } : step)) },
  schedule: DRAFT.schedule,
  timeDropped: false,
  outbound: [{ step: 'fetch', name: 'Read the page', method: 'GET', url: '', body: '', destination: { kind: 'host', host: '' }, sends: [], blocked: { why: 'unnamed', address: 'https://made-up.example.net/a', required: true } }],
};

test('an address taken out of a draft must be typed before it can be tried or saved', async () => {
  const { state, handler } = drafting();
  state.draft = TAKEN;
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flows-new]'));
    await d.setValue(d.q('[data-flows-draft-ask]'), 'Points from the news each weekday');
    await d.click(d.q('[data-flows-draft-go]'));
    await d.waitFor(() => d.q('[data-flows-review]'), { what: 'the draft' });
    assert.match(d.q('[data-flows-blocked="unnamed"]').textContent, /left out https:\/\/made-up\.example\.net\/a/);
    assert.equal(d.q('[data-flows-out-url]'), null, 'nothing is shown as where it goes');
    assert.ok(d.q('[data-flows-review-save]').disabled);
    assert.ok(d.q('[data-flows-try]').disabled);
    assert.ok(d.q('[data-flows-review-waiting]'));
    await d.setValue(d.q('[data-flows-blocked-add="step:fetch"]'), 'http://news.ycombinator.com/');
    assert.ok(d.q('[data-flows-review-save]').disabled, 'only https will do');
    assert.ok(d.q('[data-flows-blocked-hint]'));
    await d.setValue(d.q('[data-flows-blocked-add="step:fetch"]'), 'https://news.ycombinator.com/');
    assert.match(d.q('[data-flows-out-step="fetch"]').textContent, /news\.ycombinator\.com/);
    assert.ok(!d.q('[data-flows-try]').disabled);
    await d.click(d.q('[data-flows-review-save]'));
    await d.waitFor(() => state.saved, { what: 'the save' });
    assert.equal(state.saved.steps[0].url, 'https://news.ycombinator.com/');
    assert.equal(state.sent.digest, 'reviewed', 'the added address was checked by the server');
  });
});

test('a key the server finds in an added address is said before anything is saved', async () => {
  const { state, handler } = drafting();
  state.draft = TAKEN;
  state.reviewed = [{ ...DRAFT.outbound[0], url: 'https://news.ycombinator.com/?key=abc', secret: true }];
  await withDom(server, { handler }, async (d) => {
    await open(d);
    await d.click(d.q('[data-flows-new]'));
    await d.setValue(d.q('[data-flows-draft-ask]'), 'Points from the news each weekday');
    await d.click(d.q('[data-flows-draft-go]'));
    await d.waitFor(() => d.q('[data-flows-review]'), { what: 'the draft' });
    await d.setValue(d.q('[data-flows-blocked-add="step:fetch"]'), 'https://news.ycombinator.com/?key=abc');
    await d.click(d.q('[data-flows-review-save]'));
    await d.waitFor(() => d.q('[data-flows-out-secret]'), { what: 'the warning' });
    assert.ok(d.q('[data-flows-review-found]'), 'said beside the button why nothing was saved');
    assert.equal(state.saved, null);
    await d.click(d.q('[data-flows-review-save]'));
    await d.waitFor(() => state.saved, { what: 'the save' });
    assert.equal(state.sent.digest, 'reviewed');
  });
});

test('what a workflow cannot do is said plainly, apart from a failure', async () => {
  const { state, handler } = drafting();
  state.refuse = 'Noevia cannot do that yet: workflows have no email connector.';
  state.reason = 'email';
  await withDom(server, { handler }, async (d) => {
    // Chrome returns a promise from scrolling; an effect that passed it on would break on cleanup.
    d.w.HTMLElement.prototype.scrollIntoView = () => Promise.resolve();
    await open(d);
    await d.click(d.q('[data-flows-new]'));
    await d.setValue(d.q('[data-flows-draft-ask]'), 'Read my email');
    await d.click(d.q('[data-flows-draft-go]'));
    await d.waitFor(() => d.q('[data-flows-draft-refused="email"]'), { what: 'the refusal' });
    const said = d.q('[data-flows-draft-refused]').textContent;
    assert.match(said, /cannot do that yet/);
    assert.match(said, /no email connector/);
    assert.equal(d.q('[data-flows-draft-error]'), null);
    await d.setValue(d.q('[data-flows-draft-ask]'), 'Read a page');
    assert.equal(d.q('[data-flows-draft-refused]'), null, 'new words clear the old answer');
  });
});
