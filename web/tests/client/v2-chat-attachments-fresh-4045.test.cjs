'use strict';
// #4045: an unsent file attached on #/chat must not carry over when opening a fresh #/chat
// (e.g. clicking New chat / go('chat') while already on #/chat). Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('#4045: clicking New chat (go("chat")) clears an unsent #/chat attachment so the next chat sends clean', async () => {
  const uploadedTo = [];
  const chatPayloads = [];
  const handler = (rel, method) => {
    if (rel === '/api/features') return { features: {} };
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/models/installed') return [{ id: 'synth-local', name: 'Synth Local' }];
    if (rel === '/api/health') return { ok: true, inferenceUp: true };
    if (rel === '/api/routing-default') return { routing: 'auto' };
    if (/^\/api\/chats\/[^/]+\/context$/.test(rel) && method === 'POST') {
      const chatId = decodeURIComponent(rel.split('/')[3]);
      return { project: { id: `cowork-chat-context-${chatId}`, name: 'Chat attachments', files: [] } };
    }
    if (rel === '/api/jobs/upload-1') {
      return { done: true, status: 200, body: { name: 'latency.csv', path: 'latency.csv', bytes: 64 } };
    }
    if (/^\/api\/projects\/[^/]+\/files\//.test(rel) && method === 'DELETE') return { ok: true };
    if (rel.startsWith('/api/chats/') && rel.endsWith('/history')) return method === 'GET' ? { history: [], revision: 'r1' } : { ok: true, revision: 'r2' };
    if (rel.startsWith('/api/tool-approvals?chat=')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    return undefined;
  };

  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const prevXhr = global.XMLHttpRequest;
    class FakeXHR {
      constructor() { this.upload = {}; this.status = 0; this.responseText = ''; }
      open(method, url) { this.method = method; this.url = url; }
      setRequestHeader() {}
      getResponseHeader() { return null; }
      send(raw) {
        const body = JSON.parse(raw || '{}');
        const m = /^\/api\/projects\/([^/]+)\/upload/.exec(this.url);
        if (m) uploadedTo.push({ pid: decodeURIComponent(m[1]), name: body.name });
        this.status = 200;
        this.responseText = JSON.stringify({ poll: '/api/jobs/upload-1' });
        queueMicrotask(() => this.onload?.());
      }
    }
    global.XMLHttpRequest = FakeXHR;
    d.w.XMLHttpRequest = FakeXHR;

    const inner = global.fetch;
    global.fetch = (input, init = {}) => {
      const rel = String(input).replace(/^https?:\/\/[^/]+/, '');
      if (rel !== '/api/chat') return inner(input, init);
      chatPayloads.push(JSON.parse(init.body || '{}'));
      const enc = new TextEncoder();
      return Promise.resolve(new Response(new ReadableStream({
        start(c) {
          c.enqueue(enc.encode('data: {"type":"detach","kept":false}\n\n'));
          c.enqueue(enc.encode('data: {"type":"meta","model":"synth-local"}\n\n'));
          c.enqueue(enc.encode('data: {"type":"delta","text":"1. Apple"}\n\n'));
          c.enqueue(enc.encode('data: {"type":"done"}\n\n'));
          c.close();
        },
      }), { status: 200, headers: { 'content-type': 'text/event-stream' } }));
    };

    try {
      (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      (await d.ssr('/src/v2/data/chat-streams.ts')).clearChatStreams();
      const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
      const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
      const { go } = await d.ssr('/src/v2/shell/routes.ts');

      await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
      await d.settle(250);

      // 1. Attach a synthetic CSV on #/chat without sending.
      const fileInput = d.q('input[type="file"]');
      assert.ok(fileInput, 'file input is present');
      const csv = new d.w.File(['service,latency_ms,errors\nalpha,42,0\nbeta,185,3\ngamma,19,0\n'], 'latency.csv', { type: 'text/csv' });
      Object.defineProperty(fileInput, 'files', { value: [csv], configurable: true });
      await d.act(async () => { fileInput.dispatchEvent(new d.w.Event('change', { bubbles: true })); });
      await d.settle(350);

      assert.equal(uploadedTo.length, 1, 'CSV uploaded to initial draft chat context');
      assert.match(d.text(), /latency\.csv/, 'CSV chip is visible before starting a fresh chat');

      // 2. Open a fresh #/chat via go('chat') (same action as Rail New chat / Cmd+Shift+O).
      await d.act(async () => { go('chat'); });
      await d.settle(250);

      assert.doesNotMatch(d.text(), /latency\.csv/, 'unsent CSV chip must not persist in the fresh #/chat');

      // 3. Send an unrelated message; it must use a new chatId distinct from the abandoned CSV context.
      await d.setValue(d.q('textarea[aria-label="Message"]'), 'List 5 synthetic fruit names');
      await d.click(d.q('button[aria-label="Send"]'));
      await d.settle(300);

      assert.equal(chatPayloads.length, 1);
      const abandonedChatId = uploadedTo[0].pid.replace(/^cowork-chat-context-/, '');
      assert.notEqual(chatPayloads[0].chatId, abandonedChatId, 'fresh chat uses a new chatId so server context does not carry the abandoned CSV');
    } finally {
      global.XMLHttpRequest = prevXhr;
    }
  });
});
