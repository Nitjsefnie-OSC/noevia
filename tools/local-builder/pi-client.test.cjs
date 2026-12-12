'use strict';

const assert = require('node:assert/strict');
const { PassThrough } = require('node:stream');
const { test } = require('node:test');
const { createPiClient, renderModels, piArgs } = require('./lib/pi-client.cjs');
const modelId = 'fixture-' + 4;

test('RPC gates its prompt on retry disable, waits for settled and maps transient errors', async () => {
  for (const errorMessage of [null, '503 request reserved', '429 request limit', 'socket hang up']) {
    const input = new PassThrough(), output = new PassThrough(), sent = [];
    const pi = createPiClient({
      setModels: async models => assert.equal(models.providers.builder.models[0].id, modelId),
      open: async ({ args, onChatResponse }) => {
        assert.ok(args.includes('--offline'));
        input.on('data', data => {
          const cmd = JSON.parse(data);
          sent.push(cmd.type);
          const events = [{ type: 'response', id: cmd.id, success: true }];
          if (cmd.type === 'prompt') {
            onChatResponse?.({ 'x-local-builder-retries': '1', 'x-local-builder-completions': '1' });
            onChatResponse?.({ 'x-local-builder-retries': '2', 'x-local-builder-completions': '1' });
            events.push({ type: 'tool_execution_end', toolName: 'edit', isError: false },
              { type: 'agent_end', messages: errorMessage ? [{ role: 'assistant', stopReason: 'error', errorMessage }] : [] },
              { type: 'agent_settled' });
          }
          output.write(events.map(event => JSON.stringify(event) + '\n').join(''));
        });
        return { input, output, close: async () => { input.destroy(); output.destroy(); } };
      },
    });
    await pi.configure({ modelId, baseUrl: 'http://127.0.0.1:1/v1' });
    const running = pi.prompt('test prompt', { signal: new AbortController().signal, reserveCorrection() {} });
    if (errorMessage) await assert.rejects(running, { code: 'TRANSIENT', retries: 3, completions: 2 });
    else assert.deepEqual(await running, { edited: true, retries: 3, completions: 2 });
    assert.deepEqual(sent, ['set_auto_retry', 'set_auto_compaction', 'prompt']);
    assert.ok(input.destroyed);
    assert.ok(output.destroyed);
  }
  assert.equal(renderModels({ modelId, baseUrl: 'http://127.0.0.1:1/v1' }).providers.builder.models[0].maxTokens, 2048);
  assert.ok(!piArgs(modelId).includes('bash'));
});

test('retry and completion headers survive a rejected transport open', async () => {
  const pi = createPiClient({ setModels() {}, async open({ onChatResponse }) {
    onChatResponse({ 'x-local-builder-retries': '2', 'x-local-builder-completions': '1' });
    throw new Error('faux transport failure');
  } });
  await pi.configure({ modelId, baseUrl: 'http://127.0.0.1:1/v1' });
  await assert.rejects(pi.prompt('fixture', { signal: new AbortController().signal }),
    { message: 'faux transport failure', retries: 2, completions: 1 });
});


test('pi-client propagates emptyStop on empty-stop 502 header/detail and validates contextWindow', async () => {
  assert.equal(renderModels({ modelId, baseUrl: 'http://127.0.0.1:1/v1', contextWindow: 65536 }).providers.builder.models[0].contextWindow, 65536);
  assert.throws(() => renderModels({ modelId, baseUrl: 'http://127.0.0.1:1/v1', contextWindow: 1024 }), RangeError);
  assert.throws(() => renderModels({ modelId, baseUrl: 'http://127.0.0.1:1/v1', contextWindow: NaN }), RangeError);

  const input = new PassThrough(), output = new PassThrough();
  const pi = createPiClient({
    setModels() {},
    open: async ({ onChatResponse }) => {
      input.on('data', data => {
        const cmd = JSON.parse(data);
        const events = [{ type: 'response', id: cmd.id, success: true }];
        if (cmd.type === 'prompt') {
          onChatResponse?.({ 'x-local-builder-empty-stop': '1', 'x-local-builder-completions': '1' });
          events.push(
            { type: 'agent_end', messages: [{ role: 'assistant', stopReason: 'error', errorMessage: '502 empty_stop' }] },
            { type: 'agent_settled' },
          );
        }
        output.write(events.map(e => JSON.stringify(e) + '\n').join(''));
      });
      return { input, output, close: async () => { input.destroy(); output.destroy(); } };
    },
  });
  await pi.configure({ modelId, baseUrl: 'http://127.0.0.1:1/v1' });
  await assert.rejects(
    pi.prompt('fixture', { signal: new AbortController().signal }),
    err => err.code === 'TRANSIENT' && err.emptyStop === true,
  );
});
