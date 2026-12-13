'use strict';
// Regression for PB88 rollback: shell data loaders that return or throw early on non-200/404 responses must cancel the unread Response body stream.
// Leaving a Response body unread keeps Chromium's fetch resource loader open until GC, stalling Playwright waitUntil: "networkidle".
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function trackedResponse(status, bodyText, contentType = 'application/json') {
  let cancelled = false;
  const stream = new ReadableStream({
    start(controller) {
      controller.enqueue(new TextEncoder().encode(bodyText));
      controller.close();
    },
    cancel() {
      cancelled = true;
    },
  });
  const response = new Response(stream, { status, headers: { 'content-type': contentType } });
  return { response, wasCancelled: () => cancelled };
}

test('agentsFetch cancels unread body on allow404 404 and non-JSON responses', async () => {
  await withDom(server, { handler: () => undefined }, async (d) => {
    const { fetchAgentsRuns, fetchAgentsSettings } = await d.ssr('/src/v2/data/agents-api.ts');
    const origFetch = globalThis.fetch;
    try {
      const runs404 = trackedResponse(404, '{"error":"not found"}');
      const settings404 = trackedResponse(404, '{"error":"not found"}');
      const settingsText = trackedResponse(200, 'plain ok', 'text/plain');
      const queue = [runs404.response, settings404.response, settingsText.response];
      globalThis.fetch = async () => queue.shift();

      assert.equal(await fetchAgentsRuns({ archived: '0', limit: 5 }), null);
      assert.equal(runs404.wasCancelled(), true, 'GET /api/agents/runs 404 body must be cancelled');

      assert.equal(await fetchAgentsSettings(), null);
      assert.equal(settings404.wasCancelled(), true, 'GET /api/agents/settings 404 body must be cancelled');

      await fetchAgentsSettings();
      assert.equal(settingsText.wasCancelled(), true, 'non-JSON response body must be cancelled');
    } finally {
      globalThis.fetch = origFetch;
    }
  });
});

test('shell probes cancel unread bodies on non-200 responses (model-library, area-gate, agent-status, inference-queue)', async () => {
  await withDom(server, { handler: () => undefined }, async (d) => {
    const { fetchLibrary, LibraryError } = await d.ssr('/src/v2/data/model-library.ts');
    const { areaAvailable } = await d.ssr('/src/shared/area-gate.ts');
    const { fetchAgentStatus } = await d.ssr('/src/v2/data/agent-status.ts');
    const { fetchQueueSize } = await d.ssr('/src/v2/data/inference-queue.ts');
    const origFetch = globalThis.fetch;
    try {
      const lib503 = trackedResponse(503, '{"error":"not configured"}');
      globalThis.fetch = async () => lib503.response;
      await assert.rejects(() => fetchLibrary(), (e) => e instanceof LibraryError && e.status === 503);
      assert.equal(lib503.wasCancelled(), true, 'GET /api/model-library 503 body must be cancelled');

      const area404 = trackedResponse(404, '{"error":"not found"}');
      assert.equal(await areaAvailable(async () => area404.response, '/api/spaces', 'spaces'), false);
      assert.equal(area404.wasCancelled(), true, 'areaAvailable 404 body must be cancelled');

      const status404 = trackedResponse(404, '{"error":"not found"}');
      globalThis.fetch = async () => status404.response;
      assert.deepEqual(await fetchAgentStatus(), { kind: 'missing' });
      assert.equal(status404.wasCancelled(), true, 'GET /api/agent/status 404 body must be cancelled');

      const queue503 = trackedResponse(503, '{"error":"down"}');
      globalThis.fetch = async () => queue503.response;
      assert.deepEqual(await fetchQueueSize(), { kind: 'failed' });
      assert.equal(queue503.wasCancelled(), true, 'GET /api/inference/queue 503 body must be cancelled');
    } finally {
      globalThis.fetch = origFetch;
    }
  });
});
