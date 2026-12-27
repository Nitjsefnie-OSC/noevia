'use strict';
// Native AG-UI runs on the Assistants page, behind the `specialistRuns` feature flag.
// jsdom through Vite SSR with a stub fetch returning a ReadableStream of SSE frames.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { makeWorld } = require('./v2-spaces-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const sseResponse = (chunks) => {
  const enc = new TextEncoder();
  const stream = new ReadableStream({
    async start(controller) {
      for (const c of chunks) {
        await new Promise((r) => setTimeout(r, 5));
        controller.enqueue(typeof c === 'string' ? enc.encode(c) : c);
      }
      controller.close();
    },
  });
  return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
};

const frame = (id, ev) => `id: ${id}\ndata: ${JSON.stringify(ev)}\n\n`;

async function mountAssistant(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  const { AssistantsSurface } = await d.ssr('/src/v2/surfaces/Assistants.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(AssistantsSurface)));
  await d.settle(200);
}

const sendMsg = async (d, text) => {
  await d.setValue(d.q('textarea[aria-label="Message"]'), text);
  await d.click(d.q('button[aria-label="Send"]'));
};

test('SSE parser handles split frames, split UTF-8 chunks, comments and CRLF', async () => {
  const { createSseParser, parseAguiEvent } = await server.ssrLoadModule('/src/shared/agui-sse.ts');
  const parser = createSseParser();
  const enc = new TextEncoder();
  const full = ': ping\r\n\r\nid: r1:0\r\ndata: {"type":"TEXT_MESSAGE_CONTENT",\r\ndata: "messageId":"m1","delta":"café"}\r\n\r\nid: r1:1\ndata: {"type":"RUN_FINISHED","threadId":"cw1","runId":"r1"}\n\n';
  const bytes = enc.encode(full);
  // Split at arbitrary byte boundaries, including inside the multi-byte 'é' (0xc3 0xa9)
  const caféIdx = bytes.indexOf(0xc3);
  const parts = [
    bytes.slice(0, caféIdx + 1),
    bytes.slice(caféIdx + 1, caféIdx + 15),
    bytes.slice(caféIdx + 15, bytes.length - 1),
    bytes.slice(bytes.length - 1),
  ];
  const frames = [];
  for (const p of parts) frames.push(...parser.push(p));
  frames.push(...parser.finish());
  assert.equal(frames.length, 2);
  assert.equal(frames[0].id, 'r1:0');
  assert.equal(parseAguiEvent(frames[0]).delta, 'café');
  assert.equal(frames[1].id, 'r1:1');
  assert.equal(parseAguiEvent(frames[1]).type, 'RUN_FINISHED');
});

test('specialistRuns feature flag is in FeatureName and all 9 settings locales', () => {
  const root = path.join(__dirname, '..', '..');
  const apiSrc = fs.readFileSync(path.join(root, 'src', 'shared', 'features', 'api.ts'), 'utf8');
  assert.match(apiSrc, /'specialistRuns'/);
  for (const locale of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const src = fs.readFileSync(path.join(root, 'src', 'shared', 'i18n', 'settings', `${locale}.ts`), 'utf8');
    for (const id of ['label', 'description']) {
      const m = new RegExp(`'features\\.item\\.specialistRuns\\.${id}':\\s*"([^"]+)"`).exec(src);
      assert.ok(m && m[1].trim(), `${locale}: features.item.specialistRuns.${id}`);
    }
  }
});

for (const flag of [false, 'absent']) {
  test(`flag ${flag === 'absent' ? 'absent' : 'off'}: Assistants uses old /api/chat path and never calls /runs`, async () => {
    const w = makeWorld();
    const handler = (rel, method, body) => {
      if (rel === '/api/features') return { flags: flag === 'absent' ? {} : { specialistRuns: false } };
      return w.handler(rel, method, body);
    };
    await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
      await mountAssistant(d);
      await sendMsg(d, 'Hello Writer');
      await d.settle(150);
      assert.equal(d.requests.filter((r) => r.url.includes('/runs')).length, 0);
      assert.match(d.w.location.hash, /^#\/chat\//);
    });
  });
}

test('happy path: POST /runs then SSE stream renders thinking, text, and finishes', async () => {
  const w = makeWorld();
  const capturedHeaders = [];
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') {
      return json({ run: { id: 'run-1' } }, 201);
    }
    if (rel === '/api/specialists/cw1/runs/run-1/events' && method === 'GET') {
      return sseResponse([
        frame('run-1:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-1' }),
        frame('run-1:1', { type: 'THINKING_START' }),
        frame('run-1:2', { type: 'THINKING_TEXT_MESSAGE_CONTENT', delta: 'Planning reply.' }),
        frame('run-1:3', { type: 'THINKING_END' }),
        frame('run-1:4', { type: 'TEXT_MESSAGE_START', messageId: 'm1', role: 'assistant' }),
        frame('run-1:5', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Hello ' }),
        frame('run-1:6', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'world!' }),
        frame('run-1:7', { type: 'TEXT_MESSAGE_END', messageId: 'm1' }),
        frame('run-1:8', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-1' }),
      ]);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    d.w.document.cookie = 'cowork_csrf=test-csrf-123-xxxxxxxxxxxxxxxxxxxxxxxxxxxxx';
    const origFetch = global.fetch;
    global.fetch = (input, init = {}) => {
      capturedHeaders.push({ url: String(input), method: init.method || 'GET', headers: Object.fromEntries(new Headers(init.headers).entries()) });
      return origFetch(input, init);
    };
    try {
      await mountAssistant(d);
      await sendMsg(d, 'Write a greeting');
      await d.waitFor(() => d.text().includes('Hello world!'), { what: 'streamed reply text' });
      assert.match(d.text(), /Write a greeting/);
      assert.match(d.text(), /Thought for/);
      assert.equal(d.q('[data-testid="specialist-run-error"]'), null);
      const post = capturedHeaders.find((r) => r.url.endsWith('/api/specialists/cw1/runs') && r.method === 'POST');
      assert.equal(post.headers['x-csrf-token'], 'test-csrf-123-xxxxxxxxxxxxxxxxxxxxxxxxxxxxx');
    } finally {
      global.fetch = origFetch;
    }
  });
});

test('tool call + result, space_page_saved link, and unknown event type ignored', async () => {
  const w = makeWorld();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-2' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-2/events' && method === 'GET') {
      return sseResponse([
        frame('run-2:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-2' }),
        frame('run-2:1', { type: 'STATE_SNAPSHOT', snapshot: { status: 'running' } }),
        frame('run-2:2', { type: 'TOOL_CALL_START', toolCallId: 'tc1', toolCallName: 'space_page_save' }),
        frame('run-2:3', { type: 'TOOL_CALL_ARGS', toolCallId: 'tc1', delta: '{"title":"Notes"}' }),
        frame('run-2:4', { type: 'TOOL_CALL_END', toolCallId: 'tc1' }),
        frame('run-2:5', { type: 'TOOL_CALL_RESULT', messageId: 'm1-result-0', toolCallId: 'tc1', content: 'Saved', role: 'tool' }),
        frame('run-2:6', { type: 'CUSTOM', name: 'noevia.space_page_saved', value: { pageId: 'pg9', spaceId: 'sp1', title: 'Meeting notes', link: '#/spaces/sp1/pg9' } }),
        frame('run-2:7', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'All saved.' }),
        frame('run-2:8', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-2' }),
      ]);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Save a page');
    await d.waitFor(() => d.text().includes('All saved.'), { what: 'tool + saved page reply' });
    assert.match(d.text(), /Save a page to a space/); // #326: the tool's label, not its raw id
    assert.match(d.text(), /Done/);
    const link = d.q('a[href="#/spaces/sp1/pg9"]');
    assert.ok(link, 'saved page link rendered');
    assert.match(link.textContent, /Meeting notes/);
  });
});

test('INTERRUPT approval_pending: approve posts exact body, disables while in-flight, updates card, and TOOL_CALL_RESULT on same stream clears card', async () => {
  const w = makeWorld();
  const enc = new TextEncoder();
  let streamController;
  let resolvePost;
  let postPromise = new Promise((r) => { resolvePost = r; });
  const interruptPosts = [];
  const capturedHeaders = [];

  const handler = async (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-3' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-3/interrupt' && method === 'POST') {
      interruptPosts.push(typeof body === 'string' ? JSON.parse(body) : body);
      await postPromise;
      return json({ ok: true, runId: 'run-3', status: 'running' }, 200);
    }
    if (rel === '/api/specialists/cw1/runs/run-3/events' && method === 'GET') {
      const stream = new ReadableStream({
        start(controller) {
          streamController = controller;
          controller.enqueue(enc.encode(frame('run-3:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-3' })));
          controller.enqueue(enc.encode(frame('run-3:1', { type: 'TOOL_CALL_START', toolCallId: 'tc2', toolCallName: 'space_page_save' })));
          controller.enqueue(enc.encode(frame('run-3:2', { type: 'TOOL_CALL_END', toolCallId: 'tc2' })));
          controller.enqueue(enc.encode(frame('run-3:3', { type: 'INTERRUPT', interruptId: 'int-1', toolCallId: 'tc2', toolCallName: 'space_page_save', reason: 'approval_pending' })));
        },
      });
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    d.w.document.cookie = 'cowork_csrf=csrf-int-1-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx';
    const origFetch = global.fetch;
    global.fetch = (input, init = {}) => {
      capturedHeaders.push({ url: String(input), method: init.method || 'GET', headers: Object.fromEntries(new Headers(init.headers).entries()) });
      return origFetch(input, init);
    };
    try {
      await mountAssistant(d);
      await sendMsg(d, 'Save something');
      const card = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt"]'), { what: 'interrupt pending card' });
      assert.match(card.textContent, /Waiting for approval/);

      const approveBtn = d.q('button[aria-label="Approve space_page_save"]');
      const declineBtn = d.q('button[aria-label="Decline space_page_save"]');
      assert.ok(approveBtn && declineBtn, 'Approve and Decline buttons rendered');
      assert.equal(approveBtn.disabled, false);
      assert.equal(declineBtn.disabled, false);

      await d.click(approveBtn);
      await d.waitFor(() => approveBtn.disabled && declineBtn.disabled, { what: 'buttons disabled while POST in flight' });
      assert.deepEqual(interruptPosts, [{
        action: 'resume',
        interruptId: 'int-1',
        toolCallId: 'tc2',
        approved: true,
      }]);
      const intReq = capturedHeaders.find((r) => r.url.endsWith('/api/specialists/cw1/runs/run-3/interrupt') && r.method === 'POST');
      assert.equal(intReq.headers['x-csrf-token'], 'csrf-int-1-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx');

      resolvePost();
      const decision = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-decision"]'), { what: 'approved decision text' });
      assert.match(decision.textContent, /Approved/);

      // Same stream continues with TOOL_CALL_RESULT and TEXT_MESSAGE_CONTENT
      streamController.enqueue(enc.encode(frame('run-3:4', { type: 'TOOL_CALL_RESULT', messageId: 'm1-res', toolCallId: 'tc2', content: 'Saved', role: 'tool' })));
      streamController.enqueue(enc.encode(frame('run-3:5', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Done saving.' })));
      streamController.enqueue(enc.encode(frame('run-3:6', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-3' })));
      streamController.close();

      await d.waitFor(() => d.text().includes('Done saving.'), { what: 'resumed stream text' });
      assert.equal(d.qa('[data-testid="specialist-run-interrupt"]').length, 0, 'pending interrupt card cleared after TOOL_CALL_RESULT');
      assert.equal(d.requests.filter((r) => r.url.includes('/events')).length, 1, 'same SSE stream used, no second /events request');
    } finally {
      global.fetch = origFetch;
    }
  });
});

test('INTERRUPT approval_pending: decline posts approved:false and INTERRUPT declined on same stream clears card', async () => {
  const w = makeWorld();
  const enc = new TextEncoder();
  let streamController;
  const interruptPosts = [];

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-dec' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-dec/interrupt' && method === 'POST') {
      interruptPosts.push(typeof body === 'string' ? JSON.parse(body) : body);
      return json({ ok: true, runId: 'run-dec', status: 'running' }, 200);
    }
    if (rel === '/api/specialists/cw1/runs/run-dec/events' && method === 'GET') {
      const stream = new ReadableStream({
        start(controller) {
          streamController = controller;
          controller.enqueue(enc.encode(frame('dec:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-dec' })));
          controller.enqueue(enc.encode(frame('dec:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-d', toolCallName: 'space_page_save' })));
          controller.enqueue(enc.encode(frame('dec:2', { type: 'INTERRUPT', interruptId: 'int-d', toolCallId: 'tc-d', toolCallName: 'space_page_save', reason: 'approval_pending' })));
        },
      });
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Decline test');
    const declineBtn = await d.waitFor(() => d.q('button[aria-label="Decline space_page_save"]'), { what: 'Decline button' });
    await d.click(declineBtn);

    const decision = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-decision"]'), { what: 'declined decision text' });
    assert.match(decision.textContent, /Declined/);
    assert.deepEqual(interruptPosts, [{
      action: 'resume',
      interruptId: 'int-d',
      toolCallId: 'tc-d',
      approved: false,
    }]);

    streamController.enqueue(enc.encode(frame('dec:3', { type: 'INTERRUPT', interruptId: 'int-d', toolCallId: 'tc-d', toolCallName: 'space_page_save', reason: 'declined' })));
    streamController.enqueue(enc.encode(frame('dec:4', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-dec' })));
    streamController.close();

    await d.waitFor(() => d.qa('[data-testid="specialist-run-interrupt"]').length === 0, { what: 'pending interrupt cleared after declined INTERRUPT' });
  });
});

test('INTERRUPT approval_pending: HTTP error re-enables buttons and shows plain-words error', async () => {
  const w = makeWorld();
  const enc = new TextEncoder();
  let streamController;
  let attempts = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-ierr' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-ierr/interrupt' && method === 'POST') {
      attempts += 1;
      if (attempts === 1) return json({ error: 'Temporary server error.' }, 500);
      return json({ ok: true, runId: 'run-ierr', status: 'running' }, 200);
    }
    if (rel === '/api/specialists/cw1/runs/run-ierr/events' && method === 'GET') {
      const stream = new ReadableStream({
        start(controller) {
          streamController = controller;
          controller.enqueue(enc.encode(frame('ie:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-ierr' })));
          controller.enqueue(enc.encode(frame('ie:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-e', toolCallName: 'space_page_save' })));
          controller.enqueue(enc.encode(frame('ie:2', { type: 'INTERRUPT', interruptId: 'int-e', toolCallId: 'tc-e', toolCallName: 'space_page_save', reason: 'approval_pending' })));
        },
      });
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Error retry test');
    const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: 'Approve button' });
    const declineBtn = d.q('button[aria-label="Decline space_page_save"]');
    await d.click(approveBtn);

    const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-error"]'), { what: 'interrupt error message' });
    assert.match(errEl.textContent, /Temporary server error/);
    assert.equal(approveBtn.disabled, false, 'Approve re-enabled on error');
    assert.equal(declineBtn.disabled, false, 'Decline re-enabled on error');

    await d.click(approveBtn);
    const decision = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-decision"]'), { what: 'retry succeeds' });
    assert.match(decision.textContent, /Approved/);
    streamController.enqueue(enc.encode(frame('ie:3', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-ierr' })));
    streamController.close();
  });
});

test('INTERRUPT approval_pending: 409 run_conflict refreshes state and shows plain-words note', async () => {
  const w = makeWorld();
  let runGetCalls = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-409' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-409' && method === 'GET') {
      runGetCalls += 1;
      return json({ run: { runId: 'run-409', specialistId: 'cw1', chatId: null, status: 'finished', createdAt: '2026-12-02T00:00:00Z', finishedAt: '2026-12-02T00:01:00Z' } }, 200);
    }
    if (rel === '/api/specialists/cw1/runs/run-409/interrupt' && method === 'POST') {
      return json({ error: 'Already resolved.', code: 'run_conflict' }, 409);
    }
    if (rel === '/api/specialists/cw1/runs/run-409/events' && method === 'GET') {
      return sseResponse([
        frame('c:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-409' }),
        frame('c:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-c', toolCallName: 'space_page_save' }),
        frame('c:2', { type: 'INTERRUPT', interruptId: 'int-c', toolCallId: 'tc-c', toolCallName: 'space_page_save', reason: 'approval_pending' }),
        frame('c:3', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-409', result: { paused: { reason: 'approval_pending' } } }),
      ]);
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Conflict test');
    const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: 'Approve button' });
    await d.click(approveBtn);

    const note = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-conflict"]'), { what: '409 conflict note' });
    assert.match(note.textContent, /This approval was already handled/);
    assert.equal(runGetCalls, 1, 'refreshed run state via GET /runs/{runId}');
    assert.equal(d.qa('button').filter((b) => /Approve|Decline/i.test(b.textContent)).length, 0, 'buttons hidden after 409');
  });
});

test('INTERRUPT approval_pending: 404 fallback hides buttons and keeps PR A no-button pending text with no retry loop', async () => {
  const w = makeWorld();
  let interruptCalls = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-404' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-404/interrupt' && method === 'POST') {
      interruptCalls += 1;
      return json({ error: 'Not found', code: 'not_found' }, 404);
    }
    if (rel === '/api/specialists/cw1/runs/run-404/events' && method === 'GET') {
      return sseResponse([
        frame('f:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-404' }),
        frame('f:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-f', toolCallName: 'space_page_save' }),
        frame('f:2', { type: 'INTERRUPT', interruptId: 'int-f', toolCallId: 'tc-f', toolCallName: 'space_page_save', reason: 'approval_pending' }),
        frame('f:3', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-404', result: { paused: { reason: 'approval_pending' } } }),
      ]);
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Fallback test');
    const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: 'Approve button' });
    await d.click(approveBtn);

    await d.waitFor(
      () => d.qa('button').filter((b) => /Approve|Decline/i.test(b.textContent)).length === 0,
      { what: 'buttons hidden after 404 fallback' },
    );
    await d.settle(100);
    assert.equal(interruptCalls, 1, 'no retry loop on 404');
    const card = d.q('[data-testid="specialist-run-interrupt"]');
    assert.match(card.textContent, /Waiting for approval/);
    assert.match(card.textContent, /needs approval before it can run/);
    assert.equal(d.q('[data-testid="specialist-run-interrupt-error"]'), null, 'no error shown on 404 fallback');
  });
});

for (const status of [405, 503]) {
  test(`INTERRUPT approval_pending: ${status} fallback hides buttons with no retry loop`, async () => {
    const w = makeWorld();
    let interruptCalls = 0;

    const handler = (rel, method, body) => {
      if (rel === '/api/features') return { flags: { specialistRuns: true } };
      if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: `run-${status}-fb` } }, 201);
      if (rel === `/api/specialists/cw1/runs/run-${status}-fb/interrupt` && method === 'POST') {
        interruptCalls += 1;
        return json({ error: 'Unavailable', code: status === 405 ? 'method_not_allowed' : 'service_unavailable' }, status);
      }
      if (rel === `/api/specialists/cw1/runs/run-${status}-fb/events` && method === 'GET') {
        return sseResponse([
          frame('fb:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: `run-${status}-fb` }),
          frame('fb:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-fb', toolCallName: 'space_page_save' }),
          frame('fb:2', { type: 'INTERRUPT', interruptId: 'int-fb', toolCallId: 'tc-fb', toolCallName: 'space_page_save', reason: 'approval_pending' }),
          frame('fb:3', { type: 'RUN_FINISHED', threadId: 'cw1', runId: `run-${status}-fb`, result: { paused: { reason: 'approval_pending' } } }),
        ]);
      }
      return w.handler(rel, method, body);
    };

    await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
      await mountAssistant(d);
      await sendMsg(d, `Fallback ${status}`);
      const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: `Approve button ${status}` });
      await d.click(approveBtn);

      await d.waitFor(
        () => d.qa('button').filter((b) => /Approve|Decline/i.test(b.textContent)).length === 0,
        { what: `buttons hidden after ${status} fallback` },
      );
      await d.settle(100);
      assert.equal(interruptCalls, 1, `no retry loop on ${status}`);
      assert.equal(d.q('[data-testid="specialist-run-interrupt-error"]'), null, `no error shown on ${status} fallback`);
    });
  });
}

test('INTERRUPT approval_pending: 503 busy is NOT treated as unsupported and re-enables buttons', async () => {
  const w = makeWorld();
  let attempts = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-503-busy' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-503-busy/interrupt' && method === 'POST') {
      attempts += 1;
      if (attempts === 1) return json({ code: 'busy' }, 503);
      return json({ ok: true, runId: 'run-503-busy', status: 'running' }, 200);
    }
    if (rel === '/api/specialists/cw1/runs/run-503-busy/events' && method === 'GET') {
      return sseResponse([
        frame('b:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-503-busy' }),
        frame('b:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-b503', toolCallName: 'space_page_save' }),
        frame('b:2', { type: 'INTERRUPT', interruptId: 'int-b503', toolCallId: 'tc-b503', toolCallName: 'space_page_save', reason: 'approval_pending' }),
      ]);
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Busy 503');
    const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: 'Approve button' });
    const declineBtn = d.q('button[aria-label="Decline space_page_save"]');
    await d.click(approveBtn);

    const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-error"]'), { what: '503 busy error' });
    assert.match(errEl.textContent, /Could not send your response\. Try again\./);
    assert.equal(approveBtn.disabled, false, 'Approve re-enabled on 503 busy');
    assert.equal(declineBtn.disabled, false, 'Decline re-enabled on 503 busy');

    await d.click(approveBtn);
    const decision = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-decision"]'), { what: 'retry succeeds after 503 busy' });
    assert.match(decision.textContent, /Approved/);
  });
});

test('B2: getSpecialistRun validates run is an object with non-empty string runId', async () => {
  const { getSpecialistRun, SpecialistRunHttpError } = await server.ssrLoadModule('/src/shared/specialist-runs-api.ts');
  for (const badPayload of [
    {},
    { run: null },
    { run: 'not-an-object' },
    { run: { id: 'legacy-only', status: 'finished' } },
    { run: { runId: '', status: 'finished' } },
  ]) {
    await withDom(server, {
      hash: '#/assistants/cw1',
      handler: (rel, method) => {
        if (rel === '/api/specialists/cw1/runs/run-bad' && method === 'GET') return json(badPayload, 200);
        return json({}, 404);
      },
    }, async () => {
      await assert.rejects(
        () => getSpecialistRun('cw1', 'run-bad'),
        (err) => err instanceof SpecialistRunHttpError && /invalid/i.test(err.message),
      );
    });
  }
});

test('B3: rapid double-click Approve and Approve+Decline in same tick send ONE POST', async () => {
  const w = makeWorld();
  let postCount = 0;
  let resolvePost;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-dbl' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-dbl/interrupt' && method === 'POST') {
      postCount += 1;
      return new Promise((resolve) => {
        resolvePost = () => resolve(json({ ok: true, runId: 'run-dbl', status: 'running' }, 200));
      });
    }
    if (rel === '/api/specialists/cw1/runs/run-dbl/events' && method === 'GET') {
      return sseResponse([
        frame('d:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-dbl' }),
        frame('d:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-dbl', toolCallName: 'space_page_save' }),
        frame('d:2', { type: 'INTERRUPT', interruptId: 'int-dbl', toolCallId: 'tc-dbl', toolCallName: 'space_page_save', reason: 'approval_pending' }),
      ]);
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Double click test');
    const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: 'Approve button' });
    const declineBtn = d.q('button[aria-label="Decline space_page_save"]');

    // Synchronous double click Approve + click Decline before React commits disabled state
    approveBtn.click();
    approveBtn.click();
    declineBtn.click();
    await d.settle(50);

    assert.equal(postCount, 1, 'synchronous lock sends exactly ONE POST');
    resolvePost();
    await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-decision"]'), { what: 'decision rendered' });
  });
});

for (const [label, status, code] of [
  ['400 invalid_request', 400, 'invalid_request'],
  ['403 csrf_invalid', 403, 'csrf_invalid'],
]) {
  test(`B4: ${label} without server message shows translated approvalError and re-enables buttons`, async () => {
    const w = makeWorld();
    const handler = (rel, method, body) => {
      if (rel === '/api/features') return { flags: { specialistRuns: true } };
      if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: `run-${status}` } }, 201);
      if (rel === `/api/specialists/cw1/runs/run-${status}/interrupt` && method === 'POST') {
        return json({ code }, status);
      }
      if (rel === `/api/specialists/cw1/runs/run-${status}/events` && method === 'GET') {
        return sseResponse([
          frame('e4:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: `run-${status}` }),
          frame('e4:1', { type: 'TOOL_CALL_START', toolCallId: `tc-${status}`, toolCallName: 'space_page_save' }),
          frame('e4:2', { type: 'INTERRUPT', interruptId: `int-${status}`, toolCallId: `tc-${status}`, toolCallName: 'space_page_save', reason: 'approval_pending' }),
        ]);
      }
      return w.handler(rel, method, body);
    };

    await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
      await mountAssistant(d);
      await sendMsg(d, label);
      const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: 'Approve button' });
      const declineBtn = d.q('button[aria-label="Decline space_page_save"]');
      await d.click(approveBtn);

      const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-error"]'), { what: `${label} error` });
      assert.match(errEl.textContent, /Could not send your response\. Try again\./);
      assert.equal(approveBtn.disabled, false);
      assert.equal(declineBtn.disabled, false);
    });
  });
}

test('B4: network failure on interrupt POST shows translated approvalError, never raw TypeError', async () => {
  const w = makeWorld();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-net' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-net/events' && method === 'GET') {
      return sseResponse([
        frame('n:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-net' }),
        frame('n:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-net', toolCallName: 'space_page_save' }),
        frame('n:2', { type: 'INTERRUPT', interruptId: 'int-net', toolCallId: 'tc-net', toolCallName: 'space_page_save', reason: 'approval_pending' }),
      ]);
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    const origFetch = global.fetch;
    global.fetch = (input, init) => {
      if (String(input).includes('/interrupt')) {
        return Promise.reject(new TypeError('Failed to fetch'));
      }
      return origFetch(input, init);
    };
    try {
      await mountAssistant(d);
      await sendMsg(d, 'Network fail');
      const approveBtn = await d.waitFor(() => d.q('button[aria-label="Approve space_page_save"]'), { what: 'Approve button' });
      const declineBtn = d.q('button[aria-label="Decline space_page_save"]');
      await d.click(approveBtn);

      const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-interrupt-error"]'), { what: 'network error' });
      assert.match(errEl.textContent, /Could not send your response\. Try again\./);
      assert.doesNotMatch(errEl.textContent, /TypeError|Failed to fetch/);
      assert.equal(approveBtn.disabled, false);
      assert.equal(declineBtn.disabled, false);
    } finally {
      global.fetch = origFetch;
    }
  });
});

test('Polish: non-cancelled RUN_ERROR clears pendingInterrupts and empty interruptId/toolCallId is ignored', async () => {
  const w = makeWorld();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-pol-int' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-pol-int/events' && method === 'GET') {
      return sseResponse([
        frame('pi:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-pol-int' }),
        frame('pi:1', { type: 'INTERRUPT', interruptId: '', toolCallId: 'tc-bad', toolCallName: 'bad', reason: 'approval_pending' }),
        frame('pi:2', { type: 'TOOL_CALL_START', toolCallId: 'tc-p', toolCallName: 'tool_p' }),
        frame('pi:3', { type: 'INTERRUPT', interruptId: 'i-p', toolCallId: 'tc-p', toolCallName: 'tool_p', reason: 'approval_pending' }),
        frame('pi:4', { type: 'RUN_ERROR', code: 'failed', message: 'Run died' }),
      ]);
    }
    return w.handler(rel, method, body);
  };

  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Polish interrupt');
    const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-error"]'), { what: 'RUN_ERROR rendered' });
    assert.match(errEl.textContent, /Run died/);
    assert.equal(d.qa('[data-testid="specialist-run-interrupt"]').length, 0, 'pendingInterrupts cleared on non-cancelled RUN_ERROR');
  });
});

test('Cancel posts /cancel and RUN_ERROR cancelled shows normal stop, not error styling', async () => {
  const w = makeWorld();
  let pushCancelled;
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-4' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-4/cancel' && method === 'POST') {
      pushCancelled?.();
      return { ok: true, runId: 'run-4', status: 'cancelled' };
    }
    if (rel === '/api/specialists/cw1/runs/run-4/events' && method === 'GET') {
      const enc = new TextEncoder();
      const stream = new ReadableStream({
        start(controller) {
          controller.enqueue(enc.encode(frame('run-4:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-4' })));
          controller.enqueue(enc.encode(frame('run-4:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Partial ' })));
          pushCancelled = () => {
            controller.enqueue(enc.encode(frame('run-4:2', { type: 'RUN_ERROR', message: 'Cancelled', code: 'cancelled' })));
            controller.close();
          };
        },
      });
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Long task');
    await d.waitFor(() => d.text().includes('Partial '), { what: 'partial streamed text' });
    const stopBtn = await d.waitFor(() => d.q('button[aria-label="Stop generating"]'), { what: 'Stop button' });
    await d.click(stopBtn);
    const stopped = await d.waitFor(() => d.q('[data-testid="specialist-run-stopped"]'), { what: 'stopped notice' });
    assert.match(stopped.textContent, /Stopped\./);
    assert.equal(d.q('[data-testid="specialist-run-error"]'), null);
    assert.equal(d.requests.filter((r) => r.url === '/api/specialists/cw1/runs/run-4/cancel' && r.method === 'POST').length, 1);
  });
});

test('drop mid-stream reconnects with Last-Event-ID and does not duplicate rendered text', async () => {
  const w = makeWorld();
  const eventRequests = [];
  let attempt = 0;
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-5' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-5/events' && method === 'GET') {
      attempt += 1;
      if (attempt === 1) {
        return sseResponse([
          frame('run-5:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-5' }),
          frame('run-5:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'First part. ' }),
        ]);
      }
      // Server replays run-5:1 as well as run-5:2; client must deduplicate run-5:1
      return sseResponse([
        frame('run-5:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'First part. ' }),
        frame('run-5:2', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Second part.' }),
        frame('run-5:3', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-5' }),
      ]);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    const origFetch = global.fetch;
    global.fetch = (input, init = {}) => {
      if (String(input).includes('/events')) {
        eventRequests.push(Object.fromEntries(new Headers(init.headers).entries()));
      }
      return origFetch(input, init);
    };
    try {
      await mountAssistant(d);
      await sendMsg(d, 'Reconnect test');
      await d.waitFor(() => d.text().includes('Second part.'), { what: 'reconnected text' });
      assert.equal(eventRequests.length, 2);
      assert.equal(eventRequests[0]['last-event-id'], undefined);
      assert.equal(eventRequests[1]['last-event-id'], 'run-5:1');
      const runText = d.q('[data-testid="specialist-run"]').textContent;
      assert.equal(runText.split('First part.').length - 1, 1, 'First part rendered once');
    } finally {
      global.fetch = origFetch;
    }
  });
});

test('B1: savedPage ignores malicious link, normalizes /spaces/... to #/spaces/..., and omits <a> when spaceId/pageId empty', async () => {
  const w = makeWorld();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-b1' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-b1/events' && method === 'GET') {
      return sseResponse([
        frame('run-b1:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-b1' }),
        frame('run-b1:1', { type: 'CUSTOM', name: 'noevia.space_page_saved', value: { pageId: 'pg1', spaceId: 'sp1', title: 'XSS Page', link: 'javascript:alert(1)' } }),
        frame('run-b1:2', { type: 'CUSTOM', name: 'noevia.space_page_saved', value: { pageId: 'pg2', spaceId: 'sp1', title: 'Evil Page', link: 'https://evil.example/phish' } }),
        frame('run-b1:3', { type: 'CUSTOM', name: 'noevia.space_page_saved', value: { pageId: 'pg9', spaceId: 'sp1', title: 'Normal Page', link: '/spaces/sp1/pg9' } }),
        frame('run-b1:4', { type: 'CUSTOM', name: 'noevia.space_page_saved', value: { pageId: '', spaceId: 'sp1', title: 'No Page Id', link: '/spaces/sp1/' } }),
        frame('run-b1:5', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-b1' }),
      ]);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Save pages');
    await d.waitFor(() => d.text().includes('No Page Id'), { what: 'saved pages rendered, the last one too' }); // each arrives on its own (#4462)
    const links = d.qa('a');
    for (const a of links) {
      const href = a.getAttribute('href') || '';
      assert.doesNotMatch(href, /^javascript:/i);
      assert.doesNotMatch(href, /^https?:\/\/evil\.example/i);
    }
    assert.ok(d.q('a[href="#/spaces/sp1/pg1"]'), 'javascript: link replaced with hash route');
    assert.ok(d.q('a[href="#/spaces/sp1/pg2"]'), 'https://evil link replaced with hash route');
    assert.ok(d.q('a[href="#/spaces/sp1/pg9"]'), 'server /spaces/... normalized to #/spaces/...');
    assert.match(d.text(), /No Page Id/);
    assert.equal(links.filter((a) => a.textContent.includes('No Page Id')).length, 0, 'empty pageId renders plain title without <a>');
  });
});

test('B2: streamSseFrames stops on abort after reader.read() and unmount/new send aborts mid-stream without further updates', async () => {
  const { streamSseFrames } = await server.ssrLoadModule('/src/shared/agui-sse.ts');
  const ac = new AbortController();
  const enc = new TextEncoder();
  let readCount = 0;
  const body = new ReadableStream({
    pull(controller) {
      readCount += 1;
      if (readCount === 1) {
        controller.enqueue(enc.encode(frame('u:0', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'ok' })));
      } else {
        // Abort right before delivering second chunk
        ac.abort();
        controller.enqueue(enc.encode(frame('u:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'should-not-emit' })));
        controller.close();
      }
    },
  });
  const frames = [];
  await streamSseFrames(body, (f) => frames.push(f), ac.signal);
  assert.equal(frames.length, 1);
  assert.equal(frames[0].id, 'u:0');

  // DOM test: unmount mid-stream aborts without further updates
  const w = makeWorld();
  let pushLateToRun1;
  const handler = (rel, method, bodyReq) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') {
      const msg = typeof bodyReq === 'string' ? JSON.parse(bodyReq || '{}').message : bodyReq?.message;
      return json({ run: { id: msg === 'First' ? 'run-old' : 'run-new' } }, 201);
    }
    if (rel === '/api/specialists/cw1/runs/run-old/events' && method === 'GET') {
      const stream = new ReadableStream({
        start(controller) {
          controller.enqueue(enc.encode(frame('old:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-old' })));
          controller.enqueue(enc.encode(frame('old:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Old partial ' })));
          pushLateToRun1 = () => {
            try {
              controller.enqueue(enc.encode(frame('old:2', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'STALE_LEAK' })));
              controller.close();
            } catch { /* closed on cancel */ }
          };
        },
      });
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    if (rel === '/api/specialists/cw1/runs/run-new/events' && method === 'GET') {
      return sseResponse([
        frame('new:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-new' }),
        frame('new:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm2', delta: 'Fresh reply.' }),
        frame('new:2', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-new' }),
      ]);
    }
    return w.handler(rel, method, bodyReq);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'First');
    await d.waitFor(() => d.text().includes('Old partial '), { what: 'first run partial' });
    // Unmount mid-stream
    await d.mount(d.React.createElement('div', null, 'unmounted'));
    pushLateToRun1?.();
    await d.settle(50);
    assert.doesNotMatch(d.text(), /STALE_LEAK/);
  });

  // Hook test: starting a new send aborts the previous run mid-stream
  const { useSpecialistRun } = await server.ssrLoadModule('/src/v2/data/use-specialist-run.ts');
  let hookApi;
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    function Harness() {
      hookApi = useSpecialistRun('cw1');
      return d.React.createElement('div', { 'data-testid': 'hook-text' }, hookApi.text);
    }
    await d.mount(d.React.createElement(Harness));
    void hookApi.start('First');
    await d.waitFor(() => d.text().includes('Old partial '), { what: 'hook first run partial' });
    void hookApi.start('Second');
    await d.waitFor(() => d.text().includes('Fresh reply.'), { what: 'hook second run finished' });
    pushLateToRun1?.();
    await d.settle(50);
    assert.equal(d.q('[data-testid="hook-text"]').textContent, 'Fresh reply.');
  });
});

test('B3: stream error after RUN_FINISHED does not trigger reconnect or leave Reconnecting… visible', async () => {
  const w = makeWorld();
  let eventCalls = 0;
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-b3' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-b3/events' && method === 'GET') {
      eventCalls += 1;
      const enc = new TextEncoder();
      const stream = new ReadableStream({
        async start(controller) {
          controller.enqueue(enc.encode(frame('b3:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-b3' })));
          controller.enqueue(enc.encode(frame('b3:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Done!' })));
          controller.enqueue(enc.encode(frame('b3:2', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-b3' })));
          await new Promise((r) => setTimeout(r, 10));
          controller.error(new Error('network reset after terminal'));
        },
      });
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Finish then reset');
    await d.waitFor(() => d.text().includes('Done!'), { what: 'terminal text' });
    await d.settle(200);
    assert.equal(eventCalls, 1, 'no reconnect attempted after RUN_FINISHED');
    assert.doesNotMatch(d.text(), /Reconnecting/);
    assert.equal(d.q('[data-testid="specialist-run-error"]'), null);
  });
});

for (const [code, expected] of [
  ['failed', 'The assistant could not finish this reply. Try again.'],
  ['interrupted', 'The reply was interrupted before it finished.'],
  ['rate_limited', 'Too many requests right now. Wait a moment and try again.'],
]) {
  test(`B4: RUN_ERROR code=${code} renders error styling, not stopped notice`, async () => {
    const w = makeWorld();
    const handler = (rel, method, body) => {
      if (rel === '/api/features') return { flags: { specialistRuns: true } };
      if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: `run-err-${code}` } }, 201);
      if (rel === `/api/specialists/cw1/runs/run-err-${code}/events` && method === 'GET') {
        return sseResponse([
          frame('e:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: `run-err-${code}` }),
          frame('e:1', { type: 'RUN_ERROR', code, message: '' }),
        ]);
      }
      return w.handler(rel, method, body);
    };
    await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
      await mountAssistant(d);
      await sendMsg(d, `Trigger ${code}`);
      const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-error"]'), { what: `error element for ${code}` });
      assert.ok(errEl.textContent.includes(expected));
      assert.equal(d.q('[data-testid="specialist-run-stopped"]'), null);
    });
  });
}

test('B4: POST /runs HTTP failure shows error and opens no /events stream', async () => {
  const w = makeWorld();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') {
      return json({ error: 'Another run is already active.', code: 'run_conflict' }, 409);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Conflict');
    const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-error"]'), { what: 'POST /runs error' });
    assert.match(errEl.textContent, /Another run is already active/);
    assert.equal(d.requests.filter((r) => r.url.includes('/events')).length, 0);
  });
});

for (const [status, bodyObj] of [
  [404, { error: 'Run not found.', code: 'not_found' }],
  [400, { error: 'Invalid after cursor.', code: 'invalid_after' }],
]) {
  test(`B4: fatal GET /events ${status} (${bodyObj.code}) fails immediately without retry`, async () => {
    const w = makeWorld();
    let eventCalls = 0;
    const handler = (rel, method, body) => {
      if (rel === '/api/features') return { flags: { specialistRuns: true } };
      if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: `run-${status}` } }, 201);
      if (rel === `/api/specialists/cw1/runs/run-${status}/events` && method === 'GET') {
        eventCalls += 1;
        return json(bodyObj, status);
      }
      return w.handler(rel, method, body);
    };
    await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
      await mountAssistant(d);
      await sendMsg(d, `Fatal ${status}`);
      const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-error"]'), { what: `fatal ${status} error` });
      assert.ok(errEl.textContent.includes(bodyObj.error));
      await d.settle(150);
      assert.equal(eventCalls, 1, 'no retry on fatal 4xx');
    });
  });
}

test('B4: exhausted reconnect retries show connection_lost error', async () => {
  const w = makeWorld();
  let eventCalls = 0;
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-drop' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-drop/events' && method === 'GET') {
      eventCalls += 1;
      return sseResponse([]);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Drop forever');
    const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-error"]'), { what: 'connection_lost error', timeoutMs: 5000 });
    assert.match(errEl.textContent, /The connection dropped before the reply finished/);
    assert.equal(eventCalls, 5, '1 initial + 4 retries');
  });
});

test('Polish: TOOL_CALL_RESULT and non-approval_pending INTERRUPT clear pendingInterrupts; non-cancelled RUN_ERROR marks running tools failed; terminal event clears runIdRef', async () => {
  const w = makeWorld();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-pol' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-pol/events' && method === 'GET') {
      return sseResponse([
        frame('p:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-pol' }),
        frame('p:1', { type: 'TOOL_CALL_START', toolCallId: 'tc-a', toolCallName: 'tool_a' }),
        frame('p:2', { type: 'INTERRUPT', interruptId: 'i-a', toolCallId: 'tc-a', toolCallName: 'tool_a', reason: 'approval_pending' }),
        frame('p:3', { type: 'TOOL_CALL_START', toolCallId: 'tc-b', toolCallName: 'tool_b' }),
        frame('p:4', { type: 'INTERRUPT', interruptId: 'i-b', toolCallId: 'tc-b', toolCallName: 'tool_b', reason: 'approval_pending' }),
        // Resolve tc-a via TOOL_CALL_RESULT, resolve tc-b via declined INTERRUPT
        frame('p:5', { type: 'TOOL_CALL_RESULT', messageId: 'mr-a', toolCallId: 'tc-a', content: 'ok', role: 'tool' }),
        frame('p:6', { type: 'INTERRUPT', interruptId: 'i-b', toolCallId: 'tc-b', toolCallName: 'tool_b', reason: 'declined' }),
        // Start tc-c and leave it running when RUN_ERROR (failed) arrives
        frame('p:7', { type: 'TOOL_CALL_START', toolCallId: 'tc-c', toolCallName: 'tool_c' }),
        frame('p:8', { type: 'RUN_ERROR', code: 'failed', message: 'Boom' }),
      ]);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Polish test');
    const errEl = await d.waitFor(() => d.q('[data-testid="specialist-run-error"]'), { what: 'polish RUN_ERROR' });
    assert.match(errEl.textContent, /Boom/);
    assert.equal(d.qa('[data-testid="specialist-run-interrupt"]').length, 0, 'all pendingInterrupts cleared');
    assert.match(d.text(), /Failed/, 'still-running tool_c marked Failed');
    assert.doesNotMatch(d.text(), /Running/, 'no tool left in Running state');
  });

  // Also verify runIdRef is cleared on terminal event via hook directly
  const { useSpecialistRun } = await server.ssrLoadModule('/src/v2/data/use-specialist-run.ts');
  let hookApi;
  await withDom(server, {
    hash: '#/assistants/cw1',
    handler: (rel, method, body) => {
      if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-ref' } }, 201);
      if (rel === '/api/specialists/cw1/runs/run-ref/events' && method === 'GET') {
        return sseResponse([
          frame('r:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-ref' }),
          frame('r:1', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-ref' }),
        ]);
      }
      return w.handler(rel, method, body);
    },
  }, async (d) => {
    function Harness() {
      hookApi = useSpecialistRun('cw1');
      return d.React.createElement('div', { 'data-status': hookApi.status });
    }
    await d.mount(d.React.createElement(Harness));
    await hookApi.start('hi');
    await d.waitFor(() => hookApi.status === 'finished', { what: 'hook finished' });
    await hookApi.stop();
    await d.settle(50);
    assert.equal(d.requests.filter((r) => r.url.includes('/cancel')).length, 0, 'stop() after terminal event does not POST /cancel');
  });
});

test('RUN_FINISHED with result.paused sets status paused (not finished), keeps pending interrupts, and renders pausedNoteText', async () => {
  const { applyAguiEvent, INITIAL_RUN_STATE } = await server.ssrLoadModule('/src/v2/data/use-specialist-run.ts');
  let state = applyAguiEvent(INITIAL_RUN_STATE, { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-p1' });
  state = applyAguiEvent(state, {
    type: 'INTERRUPT',
    interruptId: 'int-p1',
    toolCallId: 'tc-p1',
    toolCallName: 'space_page_save',
    reason: 'approval_pending',
  });
  state = applyAguiEvent(state, {
    type: 'RUN_FINISHED',
    threadId: 'cw1',
    runId: 'run-p1',
    result: { paused: { reason: 'supervision', applied: 2 } },
  });
  assert.equal(state.status, 'paused');
  assert.notEqual(state.status, 'finished');
  assert.equal(state.pendingInterrupts.length, 1);

  const plain = applyAguiEvent(
    applyAguiEvent(INITIAL_RUN_STATE, { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-p0' }),
    { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-p0' },
  );
  assert.equal(plain.status, 'finished');
  assert.equal(plain.paused, null);

  const w = makeWorld();
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { specialistRuns: true } };
    if (rel === '/api/specialists/cw1/runs' && method === 'POST') return json({ run: { id: 'run-paused' } }, 201);
    if (rel === '/api/specialists/cw1/runs/run-paused/events' && method === 'GET') {
      return sseResponse([
        frame('p:0', { type: 'RUN_STARTED', threadId: 'cw1', runId: 'run-paused' }),
        frame('p:1', { type: 'TEXT_MESSAGE_CONTENT', messageId: 'm1', delta: 'Partial answer.' }),
        frame('p:2', { type: 'RUN_FINISHED', threadId: 'cw1', runId: 'run-paused', result: { paused: { reason: 'supervision', applied: 2 } } }),
      ]);
    }
    return w.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/assistants/cw1', handler }, async (d) => {
    await mountAssistant(d);
    await sendMsg(d, 'Paused run test');
    const pausedEl = await d.waitFor(() => d.q('[data-testid="specialist-run-paused"]'), { what: 'paused note' });
    assert.match(pausedEl.textContent, /2 changes were saved\. Step checks paused this reply before any further steps\./);
    assert.equal(d.q('[data-testid="specialist-run-stopped"]'), null);
    assert.equal(d.q('[data-testid="specialist-run-error"]'), null);
  });
});
