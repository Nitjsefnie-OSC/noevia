'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createGateClient } = require('./inference-gate-client.cjs');
const { createProviderRegistry } = require('./providers.cjs');
const re = require('./reasoning-effort.cjs');

test('H2: createGateClient sends X-Noevia-Class: user and X-Noevia-Class-Token on leases and lease.fetch when userToken set', async () => {
  const seen = [];
  const fakeFetch = async (url, init = {}) => {
    seen.push({ url: String(url), headers: init.headers });
    if (String(url).endsWith('/gate/v1/leases')) {
      const sse = 'event: granted\ndata: {"lease":"0123456789abcdef0123456789abcdef"}\n\n';
      return new Response(sse, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    return new Response(JSON.stringify({ ok: true }), { status: 200, headers: { 'content-type': 'application/json' } });
  };
  const client = createGateClient({
    baseUrl: 'http://127.0.0.1:18000',
    fetch: fakeFetch,
    userToken: 'synthetic-node-user-token-01',
    log: () => {},
  });
  const lease = await client.acquire('Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M');
  assert.ok(lease);
  assert.equal(seen[0].headers['X-Noevia-Class'], 'user');
  assert.equal(seen[0].headers['X-Noevia-Class-Token'], 'synthetic-node-user-token-01');

  const wrapped = lease.fetch(fakeFetch);
  await wrapped('http://127.0.0.1:18000/v1/chat/completions', { method: 'POST', body: '{}' });
  const h = new Headers(seen[1].headers);
  assert.equal(h.get('x-noevia-lease'), '0123456789abcdef0123456789abcdef');
  assert.equal(h.get('x-noevia-class'), 'user');
  assert.equal(h.get('x-noevia-class-token'), 'synthetic-node-user-token-01');
  await lease.release();
});

test('H2 / R2-M1: providerHeaders attaches user lane token ONLY to local llamacpp DEFAULT_PROVIDER_ID matching INFERENCE_BASE_URL', () => {
  const prevTok = process.env.INFERENCE_GATE_USER_TOKEN;
  const prevAdmin = process.env.INFERENCE_GATE_ADMIN_TOKEN;
  delete process.env.INFERENCE_GATE_ADMIN_TOKEN;
  const prevKind = process.env.MODEL_MANAGER_KIND;
  const prevBase = process.env.INFERENCE_BASE_URL;
  process.env.INFERENCE_GATE_USER_TOKEN = 'synthetic-provider-user-token-02';
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://127.0.0.1:18000';
  try {
    const local = { id: 'default', baseUrl: 'http://127.0.0.1:18000/v1', apiKey: 'local' };
    const extId = { id: 'openrouter', baseUrl: 'https://openrouter.ai/api/v1', apiKey: 'sk-ext' };
    const defaultExternalFlag = { id: 'default', baseUrl: 'http://127.0.0.1:18000/v1', apiKey: 'local', external: true };
    const defaultExternalHost = { id: 'default', baseUrl: 'https://api.example.invalid/v1', apiKey: 'sk-ext' };
    const machine = { id: 'default', baseUrl: 'http://192.0.2.2:18000/v1', apiKey: 'local', machine: { id: 'm1' } };
    const { providerHeaders } = createProviderRegistry({ PROVIDERS: [local, extId], DEFAULT_PROVIDER_ID: 'default' });

    // Local llamacpp gate matching INFERENCE_BASE_URL -> sends user token
    const hLocal = providerHeaders(local);
    assert.equal(hLocal['X-Noevia-Class'], 'user');
    assert.equal(hLocal['X-Noevia-Class-Token'], 'synthetic-provider-user-token-02');

    // Non-default, external flag, external URL, or remote machine -> NEVER sends user token
    assert.equal(providerHeaders(extId)['X-Noevia-Class-Token'], undefined);
    assert.equal(providerHeaders(defaultExternalFlag)['X-Noevia-Class-Token'], undefined);
    assert.equal(providerHeaders(defaultExternalHost)['X-Noevia-Class-Token'], undefined);
    assert.equal(providerHeaders(machine)['X-Noevia-Class-Token'], undefined);

    process.env.INFERENCE_GATE_ADMIN_TOKEN = process.env.INFERENCE_GATE_USER_TOKEN;
    assert.equal(providerHeaders(local)['X-Noevia-Class-Token'], undefined);
    delete process.env.INFERENCE_GATE_ADMIN_TOKEN;

    process.env.INFERENCE_GATE_USER_TOKEN = 'synthetic-invalid\x01user';
    assert.throws(() => providerHeaders(local), { message: 'Invalid inference gate credential configuration' });
    assert.equal(providerHeaders(defaultExternalHost)['X-Noevia-Class-Token'], undefined);
    process.env.INFERENCE_GATE_USER_TOKEN = 'synthetic-provider-user-token-02';

    // Non-llamacpp MODEL_MANAGER_KIND -> NEVER sends user token
    process.env.MODEL_MANAGER_KIND = 'openai';
    assert.equal(providerHeaders(local)['X-Noevia-Class-Token'], undefined);

    // Unset INFERENCE_BASE_URL -> NEVER sends user token
    process.env.MODEL_MANAGER_KIND = 'llamacpp';
    delete process.env.INFERENCE_BASE_URL;
    assert.equal(providerHeaders(local)['X-Noevia-Class-Token'], undefined);
  } finally {
    if (prevTok === undefined) delete process.env.INFERENCE_GATE_USER_TOKEN;
    else process.env.INFERENCE_GATE_USER_TOKEN = prevTok;
    if (prevAdmin === undefined) delete process.env.INFERENCE_GATE_ADMIN_TOKEN;
    else process.env.INFERENCE_GATE_ADMIN_TOKEN = prevAdmin;
    if (prevKind === undefined) delete process.env.MODEL_MANAGER_KIND;
    else process.env.MODEL_MANAGER_KIND = prevKind;
    if (prevBase === undefined) delete process.env.INFERENCE_BASE_URL;
    else process.env.INFERENCE_BASE_URL = prevBase;
  }
});

test('H6: reasoning-effort.cjs sends real reasoning_effort for local NemoChonk/Mistral-5 models', () => {
  const prevKind = process.env.MODEL_MANAGER_KIND;
  const prevBase = process.env.INFERENCE_BASE_URL;
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://127.0.0.1:18000';
  try {
    const local = { id: 'default', baseUrl: 'http://127.0.0.1:18000', apiKey: 'local', capabilities: {} };
    const model = 'NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE';
    assert.equal(re.modeFor(local, model, 'high'), 'real');
    assert.equal(re.modeFor(local, model, 'low'), 'real');
    assert.equal(re.modeFor(local, model, 'default'), 'off');
    const body = re.requestBody({ model, messages: [{ role: 'user', content: 'hi' }] }, 'high', 'real', local);
    assert.equal(body.reasoning_effort, 'high');
    assert.equal(body.chat_template_kwargs, undefined);
  } finally {
    if (prevKind === undefined) delete process.env.MODEL_MANAGER_KIND;
    else process.env.MODEL_MANAGER_KIND = prevKind;
    if (prevBase === undefined) delete process.env.INFERENCE_BASE_URL;
    else process.env.INFERENCE_BASE_URL = prevBase;
  }
});
