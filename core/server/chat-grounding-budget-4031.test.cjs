'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { EventEmitter } = require('node:events');

const runtimeIdentity = require('./runtime-identity.cjs');
const reasoningEffort = require('./reasoning-effort.cjs');
const thinkingBudget = require('./thinking-budget.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');

const hasDavWasm =
  fs.existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) ||
  process.env.DAV_PARSE_WASM_REQUIRED === '1';
const { createChatHandler } = hasDavWasm ? require('./chat.cjs') : {};

const fixture = JSON.parse(
  fs.readFileSync(path.join(__dirname, '../tests/fixtures/chat-grounding-4031.v1.json'), 'utf8'),
);

test('#4031 shared table: runtime-identity.cjs matches Rust identity.rs grounding rules', () => {
  assert.ok(fixture.cases.length >= 4);
  for (const c of fixture.cases) {
    assert.equal(
      runtimeIdentity.hasCodeExecutionTool(c.boundTools),
      c.expectHasCodeTool,
      `${c.name}: hasCodeExecutionTool`,
    );
    const text = runtimeIdentity.part({
      model: c.model,
      local: c.isLocal,
      machine: c.machine,
      providerLabel: c.providerLabel,
      toolsOffered: c.boundTools.length > 0,
      boundTools: c.boundTools,
    });
    for (const needle of c.expectContains) {
      assert.ok(text.includes(needle), `${c.name}: expected ${JSON.stringify(needle)} in:\n${text}`);
    }
    for (const needle of c.expectExcludes) {
      assert.ok(!text.includes(needle), `${c.name}: unexpected ${JSON.stringify(needle)} in:\n${text}`);
    }
  }
});

test('#4031: Node nativeThinking matches Qwen3.x and Qwen4+ models on the local engine (parity with Rust #4096)', () => {
  const savedKind = process.env.MODEL_MANAGER_KIND;
  const savedBase = process.env.INFERENCE_BASE_URL;
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://default.invalid/v1';
  try {
    const provider = { id: 'default', baseUrl: 'http://default.invalid/v1' };
    for (const model of [
      'Qwen4-35B-A3B-abliterated-UD-Q4_K_XL',
      'Qwen3.8-Flash-Next-GSQ-RCO',
      'qwen3.5-9b-synthetic',
      'org/Qwen5-32B',
    ]) {
      const mode = reasoningEffort.modeFor(provider, model, 'low');
      assert.equal(mode, 'real', `${model} must use real nativeThinking mode`);
      const req = reasoningEffort.requestBody({ model, messages: [{ role: 'user', content: 'hi' }] }, 'low', mode, provider);
      assert.equal(req.chat_template_kwargs?.enable_thinking, false, `${model} low effort disables thinking natively`);
    }
    assert.equal(reasoningEffort.modeFor(provider, 'qwen2.5-7b', 'low'), 'hint');
  } finally {
    if (savedKind === undefined) delete process.env.MODEL_MANAGER_KIND; else process.env.MODEL_MANAGER_KIND = savedKind;
    if (savedBase === undefined) delete process.env.INFERENCE_BASE_URL; else process.env.INFERENCE_BASE_URL = savedBase;
  }
});

test('#4031: regular chat system prompt derives bound tools manifest from actual bound tools and short coding reply keeps full thinking budget', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const savedKind = process.env.MODEL_MANAGER_KIND;
  const savedBase = process.env.INFERENCE_BASE_URL;
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://default.invalid';
  t.after(() => {
    if (savedKind === undefined) delete process.env.MODEL_MANAGER_KIND; else process.env.MODEL_MANAGER_KIND = savedKind;
    if (savedBase === undefined) delete process.env.INFERENCE_BASE_URL; else process.env.INFERENCE_BASE_URL = savedBase;
  });
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-4031-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const requests = [];
  const events = [];
  const res = Object.assign(new EventEmitter(), {
    writeHead() {},
    write(chunk) {
      for (const line of String(chunk).split('\n')) {
        if (line.startsWith('data:')) try { events.push(JSON.parse(line.slice(5))); } catch {}
      }
    },
    end() { this.writableEnded = true; this.emit('finish'); },
    writableEnded: false,
    destroyed: false,
  });

  const shortThought = 'Check parse_semver edge cases and note no code-exec tool is bound. '.repeat(6);
  const fetch = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) requests.push(JSON.parse(options.body));
    const chunks = [
      `data: ${JSON.stringify({ choices: [{ delta: { reasoning_content: shortThought } }] })}\n\n`,
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'I can write parse_semver, but I cannot execute Python here.' } }] })}\n\n`,
      `data: ${JSON.stringify({ usage: { prompt_tokens: 400, completion_tokens: 197, total_tokens: 597 } })}\n\n`,
      'data: [DONE]\n\n',
    ];
    return { ok: true, status: 200, body: (async function* () { for (const c of chunks) yield Buffer.from(c); })() };
  };

  const boundSchemas = [
    { type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } },
    { type: 'function', function: { name: 'read_project_file', description: 'read', parameters: { type: 'object', properties: {} } } },
  ];
  const catalogue = [{ name: 'synthetic-smart', contextTokens: 32768 }];
  const { handleChat } = createChatHandler({
    fs, path, crypto, fetch, reasoningEffort,
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'synthetic-smart', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    authService: { audit() {}, db: { prepare: () => ({ get: () => undefined }) } },
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-member', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => null,
    skillsIndexFor: () => [],
    getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }),
    providerHeaders: () => ({}),
    autoRoles: () => ({ fast: 'synthetic-smart', smart: 'synthetic-smart' }),
    visionDescriptions: new Map(),
    visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    oauthServerIds: () => new Set(),
    accountReady: () => true,
    mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: ['core'], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({}) },
    resolveTools: () => ({ tools: boundSchemas, dropped: [] }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: () => ({ text: 'reduced' }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000,
    json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => 'synthetic-smart',
    classifyFastOrSmart: async () => 'smart',
    servedCatalogue: async () => catalogue,
    modelsInstalled: async () => catalogue,
    missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [{ id: 'core' }],
    grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false,
    recordUsage() {}, recordToolUse() {},
    executeToolCall: async () => 'unused', awaitApproval: async () => 'approve',
  });

  await handleChat({}, res, {
    chatId: 'qa-4031-chat',
    message: 'Write a 10-line Python function parse_semver(s) returning (major, minor, patch) or raising ValueError, plus 3 assert tests. Can you execute Python right now to run those asserts, or only write code?',
  });

  assert.equal(requests.length, 1);
  const sysText = requests[0].messages.filter((m) => m.role === 'system').map((m) => m.content).join('\n');
  assert.ok(sysText.includes('Tools bound for this turn: get_current_time, read_project_file.'), sysText);
  assert.ok(sysText.includes(runtimeIdentity.NO_CODE_EXEC_LINE), sysText);
  const meta = events.find((e) => e.type === 'meta' && e.thinkingCap !== undefined);
  assert.equal(meta?.thinkingCap, thinkingBudget.thinkingCap('default', 8192));
  assert.equal(events.some((e) => e.type === 'warning' && /Thinking reached its budget/.test(e.text)), false);
});

test('#4031: dual reasoning_content + reasoning on one SSE frame does not double-drain thinking budget on round 2', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const savedKind = process.env.MODEL_MANAGER_KIND;
  const savedBase = process.env.INFERENCE_BASE_URL;
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://default.invalid';
  t.after(() => {
    if (savedKind === undefined) delete process.env.MODEL_MANAGER_KIND; else process.env.MODEL_MANAGER_KIND = savedKind;
    if (savedBase === undefined) delete process.env.INFERENCE_BASE_URL; else process.env.INFERENCE_BASE_URL = savedBase;
  });
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-4031-dual-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const events = [];
  const res = Object.assign(new EventEmitter(), {
    writeHead() {},
    write(chunk) {
      for (const line of String(chunk).split('\n')) {
        if (line.startsWith('data:')) try { events.push(JSON.parse(line.slice(5))); } catch {}
      }
    },
    end() { this.writableEnded = true; this.emit('finish'); },
    writableEnded: false,
    destroyed: false,
  });

  let callCount = 0;
  const mirroredThought = 'a'.repeat(800);
  const fetch = async () => {
    callCount += 1;
    const chunks = callCount === 1
      ? [
          `data: ${JSON.stringify({ choices: [{ delta: { reasoning_content: mirroredThought, reasoning: mirroredThought } }] })}\n\n`,
          `data: ${JSON.stringify({ choices: [{ delta: { tool_calls: [{ index: 0, id: 'call-1', type: 'function', function: { name: 'get_current_time', arguments: '{}' } }] } }] })}\n\n`,
          'data: [DONE]\n\n',
        ]
      : [
          `data: ${JSON.stringify({ choices: [{ delta: { content: 'Done.' } }] })}\n\n`,
          'data: [DONE]\n\n',
        ];
    return { ok: true, status: 200, body: (async function* () { for (const c of chunks) yield Buffer.from(c); })() };
  };

  const boundSchemas = [
    { type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } },
  ];
  const catalogue = [{ name: 'synthetic-smart', contextTokens: 32768 }];
  const { handleChat } = createChatHandler({
    fs, path, crypto, fetch, reasoningEffort,
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'synthetic-smart', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    authService: { audit() {}, db: { prepare: () => ({ get: () => undefined }) } },
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-member', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => null,
    skillsIndexFor: () => [],
    getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }),
    providerHeaders: () => ({}),
    autoRoles: () => ({ fast: 'synthetic-smart', smart: 'synthetic-smart' }),
    visionDescriptions: new Map(),
    visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    oauthServerIds: () => new Set(),
    accountReady: () => true,
    mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: ['core'], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({}) },
    resolveTools: () => ({ tools: boundSchemas, dropped: [] }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: () => ({ text: '2026-12-18T00:00:00Z' }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000,
    json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => 'synthetic-smart',
    classifyFastOrSmart: async () => 'smart',
    servedCatalogue: async () => catalogue,
    modelsInstalled: async () => catalogue,
    missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [{ id: 'core' }],
    grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false,
    recordUsage() {}, recordToolUse() {},
    executeToolCall: async () => '2026-12-18T00:00:00Z',
    awaitApproval: async () => 'approve',
  });

  await handleChat({}, res, { chatId: 'qa-4031-dual', message: 'What time is it? Explain carefully.' });
  const caps = events.filter((e) => e.type === 'meta' && e.thinkingCap !== undefined).map((e) => e.thinkingCap);
  assert.deepEqual(caps, [2048, 1848], '800 mirrored chars must deduct 200 tokens (1848), not 400 tokens (1648)');
});
