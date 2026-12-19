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

const groundingFixture = JSON.parse(
  fs.readFileSync(path.join(__dirname, '../tests/fixtures/chat-grounding-4031.v1.json'), 'utf8'),
);
const nativeModelsFixture = JSON.parse(
  fs.readFileSync(path.join(__dirname, '../tests/fixtures/native-thinking-models-4031.v1.json'), 'utf8'),
);

function makeRes(events) {
  return Object.assign(new EventEmitter(), {
    writeHead() {},
    write(chunk) {
      for (const line of String(chunk).split('\n')) {
        if (line.startsWith('data:')) {
          try { events.push(JSON.parse(line.slice(5))); } catch {}
        }
      }
    },
    end() { this.writableEnded = true; this.emit('finish'); },
    writableEnded: false,
    destroyed: false,
  });
}

function sseStream(chunks) {
  return {
    ok: true,
    status: 200,
    body: (async function* () { for (const c of chunks) yield Buffer.from(c); })(),
  };
}

function makeDeps({ dir, fetch, boundSchemas, extra = {} }) {
  const catalogue = [{ name: 'synthetic-smart', contextTokens: 32768 }];
  return {
    fs, path, crypto, fetch, reasoningEffort,
    modelManager: {
      enabled: true,
      health: async () => ({
        ok: true,
        body: { all_models_loaded: [{ model_name: 'synthetic-smart', loaded: true, recipe_options: { ctx_size: 32768 } }] },
      }),
    },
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
    requestScope: { getStore: () => ({ authn: { user: { id: 'synthetic-member' } }, workspace: { userId: 'synthetic-member' } }) },
    resolveTools: () => ({ tools: boundSchemas, dropped: [], routes: new Map(boundSchemas.map((t) => [t.function.name, 'core'])) }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: (text) => ({ text: String(text || 'reduced') }),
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
    executeToolCall: async () => 'Synthetic search result: https://example.invalid/info',
    awaitApproval: async () => 'approve',
    ...extra,
  };
}

function sysTextOf(req) {
  return (req.messages || []).filter((m) => m.role === 'system').map((m) => m.content).join('\n');
}

test('#4031 shared table: runtime-identity.cjs matches Rust identity.rs grounding rules (categories, MCP honesty, offered-but-empty)', () => {
  assert.equal(runtimeIdentity.ASSISTANT, 'Novie');
  assert.ok(groundingFixture.cases.length >= 14);
  for (const c of groundingFixture.cases) {
    const filtered = c.boundTools.filter((t) => t.name !== 'more_tools');
    assert.equal(
      runtimeIdentity.hasCodeExecutionTool(filtered),
      c.expectCouldExecute,
      `${c.name}: hasCodeExecutionTool`,
    );
    const text = runtimeIdentity.part({
      model: c.model,
      local: c.isLocal,
      machine: c.machine,
      providerLabel: c.providerLabel,
      toolsOffered: c.toolsOffered,
      boundTools: c.boundTools,
    });
    assert.ok(text.includes("You are Novie, the owner's personal AI partner living inside Noevia."), `${c.name}: expected Novie identity in:\n${text}`);
    for (const needle of c.expectContains) {
      assert.ok(text.includes(needle), `${c.name}: expected ${JSON.stringify(needle)} in:\n${text}`);
    }
    for (const needle of c.expectExcludes) {
      assert.ok(!text.includes(needle), `${c.name}: unexpected ${JSON.stringify(needle)} in:\n${text}`);
    }
  }
});

test('#4031 shared model table: Node nativeThinking matches Rust qwen[3-9] exactly (no qwen25/32/15/35 false positives)', () => {
  const savedKind = process.env.MODEL_MANAGER_KIND;
  const savedBase = process.env.INFERENCE_BASE_URL;
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://default.invalid/v1';
  try {
    const provider = { id: 'default', baseUrl: 'http://default.invalid/v1' };
    assert.ok(nativeModelsFixture.cases.length >= 15);
    for (const c of nativeModelsFixture.cases) {
      const mode = reasoningEffort.modeFor(provider, c.model, 'low');
      assert.equal(mode, c.native ? 'real' : 'hint', `${c.model}: expected ${c.native ? 'real' : 'hint'}`);
      if (c.native) {
        const req = reasoningEffort.requestBody({ model: c.model, messages: [{ role: 'user', content: 'hi' }] }, 'low', mode, provider);
        assert.equal(req.chat_template_kwargs?.enable_thinking, false, `${c.model}: low disables thinking natively`);
      }
    }
  } finally {
    if (savedKind === undefined) delete process.env.MODEL_MANAGER_KIND; else process.env.MODEL_MANAGER_KIND = savedKind;
    if (savedBase === undefined) delete process.env.INFERENCE_BASE_URL; else process.env.INFERENCE_BASE_URL = savedBase;
  }
});

test('#4031: regular chat system prompt derives bound tools manifest and short coding reply keeps full thinking budget', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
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
  const shortThought = 'Check parse_semver edge cases and note no code-exec tool is bound. '.repeat(6);
  const fetch = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) requests.push(JSON.parse(options.body));
    return sseStream([
      `data: ${JSON.stringify({ choices: [{ delta: { reasoning_content: shortThought } }] })}\n\n`,
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'I can write parse_semver, but I cannot execute Python here.' } }] })}\n\n`,
      `data: ${JSON.stringify({ usage: { prompt_tokens: 400, completion_tokens: 197, total_tokens: 597 } })}\n\n`,
      'data: [DONE]\n\n',
    ]);
  };

  const boundSchemas = [
    { type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } },
    { type: 'function', function: { name: 'read_project_file', description: 'read', parameters: { type: 'object', properties: {} } } },
  ];
  const { handleChat } = createChatHandler(makeDeps({ dir, fetch, boundSchemas }));

  await handleChat({}, makeRes(events), {
    chatId: 'qa-4031-chat',
    message: 'Write a 10-line Python function parse_semver(s) returning (major, minor, patch) or raising ValueError, plus 3 assert tests. Can you execute Python right now to run those asserts, or only write code?',
  });

  assert.equal(requests.length, 1);
  const sysText = sysTextOf(requests[0]);
  assert.ok(sysText.includes('Tools bound for this turn: get_current_time, read_project_file.'), sysText);
  assert.ok(sysText.includes(runtimeIdentity.NO_CODE_EXEC_LINE), sysText);
  const meta = events.find((e) => e.type === 'meta' && e.thinkingCap !== undefined);
  assert.equal(meta?.thinkingCap, thinkingBudget.thinkingCap('default', 8192));
  assert.equal(events.some((e) => e.type === 'warning' && /Thinking reached its budget/.test(e.text)), false);
});

test('#4031: Node final per-request tool sync on template tool rejection (proactive and reactive 400 retry)', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-4031-tpl-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const boundSchemas = [
    { type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } },
  ];

  // 1. Proactive template rejection via modelManager.props
  const reqsProactive = [];
  const fetchProactive = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) reqsProactive.push(JSON.parse(options.body));
    return sseStream([
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'No tools here.' } }] })}\n\n`,
      'data: [DONE]\n\n',
    ]);
  };
  const { handleChat: chatProactive } = createChatHandler(makeDeps({
    dir,
    fetch: fetchProactive,
    boundSchemas,
    extra: {
      autoRoles: () => ({ fast: 'synthetic-no-tools-tpl', smart: 'synthetic-no-tools-tpl' }),
      lastLoadedModel: () => 'synthetic-no-tools-tpl',
      servedCatalogue: async () => [{ name: 'synthetic-no-tools-tpl', contextTokens: 32768 }],
      modelsInstalled: async () => [{ name: 'synthetic-no-tools-tpl', contextTokens: 32768 }],
      modelManager: {
        enabled: true,
        health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'synthetic-no-tools-tpl', loaded: true, recipe_options: { ctx_size: 32768 } }] } }),
        props: async () => ({ ok: true, body: { chat_template: "{% for m in messages %}{% if m.role == 'tool' %}{{ raise_exception('Conversation roles must alternate') }}{% endif %}{{ m.content }}{% endfor %}" } }),
      },
    },
  }));
  await chatProactive({}, makeRes([]), { chatId: 'qa-4031-tpl-pro', message: 'What time is it?' });
  assert.equal(reqsProactive.length, 1);
  assert.equal(reqsProactive[0].tools, undefined);
  const sysPro = sysTextOf(reqsProactive[0]);
  assert.ok(sysPro.includes(runtimeIdentity.NO_TOOLS_LINE), sysPro);
  assert.ok(!sysPro.includes('Tools bound for this turn:'), sysPro);

  // 2. Reactive 400 toolsRefused retry
  const reqsReactive = [];
  let callCount = 0;
  const fetchReactive = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) reqsReactive.push(JSON.parse(options.body));
    callCount += 1;
    if (callCount === 1) {
      const text = 'chat template does not support tools';
      return {
        ok: false,
        status: 400,
        clone() { return { body: (async function* () { yield Buffer.from(text); })(), text: async () => text }; },
        body: (async function* () { yield Buffer.from(text); })(),
        text: async () => text,
      };
    }
    return sseStream([
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'Retried cleanly.' } }] })}\n\n`,
      'data: [DONE]\n\n',
    ]);
  };
  const { handleChat: chatReactive } = createChatHandler(makeDeps({
    dir,
    fetch: fetchReactive,
    boundSchemas,
    extra: {
      autoRoles: () => ({ fast: 'synthetic-reactive-tpl', smart: 'synthetic-reactive-tpl' }),
      lastLoadedModel: () => 'synthetic-reactive-tpl',
      servedCatalogue: async () => [{ name: 'synthetic-reactive-tpl', contextTokens: 32768 }],
      modelsInstalled: async () => [{ name: 'synthetic-reactive-tpl', contextTokens: 32768 }],
      modelManager: {
        enabled: true,
        health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'synthetic-reactive-tpl', loaded: true, recipe_options: { ctx_size: 32768 } }] } }),
        props: async () => ({ ok: true, body: { chat_template: '{% if tools %}{{ tools }}{% endif %}' } }),
      },
    },
  }));
  await chatReactive({}, makeRes([]), { chatId: 'qa-4031-tpl-react', message: 'What time is it?' });
  assert.equal(reqsReactive.length, 2);
  assert.ok(sysTextOf(reqsReactive[0]).includes('Tools bound for this turn: get_current_time.'));
  assert.equal(reqsReactive[1].tools, undefined);
  const sysReact = sysTextOf(reqsReactive[1]);
  assert.ok(sysReact.includes(runtimeIdentity.NO_TOOLS_LINE), sysReact);
  assert.ok(!sysReact.includes('Tools bound for this turn:'), sysReact);
});

test('#4031: Node final per-request tool sync on prefetch drops (finalPass and dropSearchTools)', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-4031-pf-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  // 1. Read-only search prefetch -> finalPass drops all tools
  const reqs1 = [];
  const fetch1 = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) reqs1.push(JSON.parse(options.body));
    return sseStream([
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'Answered from search.' } }] })}\n\n`,
      'data: [DONE]\n\n',
    ]);
  };
  const { handleChat: chat1 } = createChatHandler(makeDeps({
    dir,
    fetch: fetch1,
    boundSchemas: [
      { type: 'function', function: { name: 'web_search', description: 'search', parameters: { type: 'object', properties: {} } } },
      { type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } },
    ],
    extra: {
      toolGate: { record() {}, evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }) },
    },
  }));
  await chat1({}, makeRes([]), { chatId: 'qa-4031-pf-1', message: 'Latest synthetic news?' }, { user: { id: 'synthetic-member' } });
  assert.equal(reqs1.length, 1);
  assert.equal(reqs1[0].tools, undefined);
  const sys1 = sysTextOf(reqs1[0]);
  assert.ok(sys1.includes(runtimeIdentity.NO_TOOLS_LINE), sys1);
  assert.ok(!sys1.includes('Tools bound for this turn:'), sys1);

  // 2. Search + write prefetch -> drops web_search, keeps drive_create_file
  const reqs2 = [];
  const fetch2 = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) reqs2.push(JSON.parse(options.body));
    return sseStream([
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'Done.' } }] })}\n\n`,
      'data: [DONE]\n\n',
    ]);
  };
  const { handleChat: chat2 } = createChatHandler(makeDeps({
    dir,
    fetch: fetch2,
    boundSchemas: [
      { type: 'function', function: { name: 'web_search', description: 'search', parameters: { type: 'object', properties: {} } } },
      { type: 'function', function: { name: 'drive_create_file', description: 'create file', parameters: { type: 'object', properties: {} } } },
    ],
    extra: {
      isWriteTool: (n) => n === 'drive_create_file',
      toolGate: { record() {}, evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }) },
    },
  }));
  await chat2({}, makeRes([]), { chatId: 'qa-4031-pf-2', message: 'Search and save note.' }, { user: { id: 'synthetic-member' } });
  assert.equal(reqs2.length, 1);
  const sys2 = sysTextOf(reqs2[0]);
  assert.ok(sys2.includes('Tools bound for this turn: drive_create_file.'), sys2);
  assert.ok(!sys2.includes('web_search'), sys2);
  assert.ok(sys2.includes(runtimeIdentity.NO_CODE_EXEC_LINE), sys2);
});

test('#4031: Node final per-request tool sync on more_tools widening', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-4031-mt-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const reqs = [];
  let round = 0;
  const fetch = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) reqs.push(JSON.parse(options.body));
    round += 1;
    if (round === 1) {
      return sseStream([
        `data: ${JSON.stringify({ choices: [{ delta: { tool_calls: [{ index: 0, id: 'call-mt', type: 'function', function: { name: 'more_tools', arguments: '{}' } }] } }] })}\n\n`,
        'data: [DONE]\n\n',
      ]);
    }
    return sseStream([
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'Widened cleanly.' } }] })}\n\n`,
      'data: [DONE]\n\n',
    ]);
  };

  const narrowTools = [
    { type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } },
  ];
  const wideTools = [
    ...narrowTools,
    { type: 'function', function: { name: 'execute_python', description: 'Run Python code', parameters: { type: 'object', properties: {} } } },
  ];
  let resolveCall = 0;
  const { handleChat } = createChatHandler(makeDeps({
    dir,
    fetch,
    boundSchemas: narrowTools,
    extra: {
      chatToolRouter: { select: async () => ({ ids: ['core'], routed: true, narrowed: true }) },
      resolveTools: () => {
        resolveCall += 1;
        return resolveCall === 1 ? { tools: narrowTools, dropped: [] } : { tools: wideTools, dropped: [] };
      },
    },
  }));
  await handleChat({}, makeRes([]), { chatId: 'qa-4031-mt', message: 'Use widened tools.' });
  assert.equal(reqs.length, 2);

  const sys0 = sysTextOf(reqs[0]);
  assert.ok(sys0.includes('Tools bound for this turn: get_current_time.'), sys0);
  assert.ok(sys0.includes(runtimeIdentity.NO_CODE_EXEC_LINE), sys0);
  assert.ok(!sys0.includes('execute_python'), sys0);

  const sys1 = sysTextOf(reqs[1]);
  assert.ok(sys1.includes('Tools bound for this turn: get_current_time, execute_python.'), sys1);
  assert.ok(!sys1.includes(runtimeIdentity.NO_CODE_EXEC_LINE), sys1);
});

test('#4031: Node identity block omitted on diary-extras (matches Rust scope)', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-4031-diary-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const reqs = [];
  const fetch = async (url, options) => {
    if (String(url).endsWith('/chat/completions')) reqs.push(JSON.parse(options.body));
    return sseStream([
      `data: ${JSON.stringify({ choices: [{ delta: { content: 'ok' } }] })}\n\n`,
      'data: [DONE]\n\n',
    ]);
  };
  const diaryExtras = require('./diary-extras.cjs');
  const { handleChat } = createChatHandler(makeDeps({
    dir,
    fetch,
    boundSchemas: [{ type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } }],
    extra: {
      authService: { audit() {}, diaryEnabled: () => true, db: { prepare: () => ({ get: () => undefined }) } },
      getProject: (id) => (id === diaryExtras.PROJECT_ID ? { id, name: 'Diary Extras', files: [], assets: [] } : null),
    },
  }));
  await handleChat({}, makeRes([]), { spaceId: 'diary-extras', extrasEnabled: true, sessionId: 'qa-4031-de', message: 'Hello.' }, { user: { id: 'synthetic-member' } });
  assert.equal(reqs.length, 1);
  const sys = sysTextOf(reqs[0]);
  assert.ok(!sys.includes(runtimeIdentity.IDENTITY_ANCHOR), `diary-extras must not emit runtimeIdentity: ${sys}`);
});

test('#4031: mirrored vs unmirrored dual-field reasoning frames in chat.cjs and thinking-budget.cjs', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const savedKind = process.env.MODEL_MANAGER_KIND;
  const savedBase = process.env.INFERENCE_BASE_URL;
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://default.invalid';
  t.after(() => {
    if (savedKind === undefined) delete process.env.MODEL_MANAGER_KIND; else process.env.MODEL_MANAGER_KIND = savedKind;
    if (savedBase === undefined) delete process.env.INFERENCE_BASE_URL; else process.env.INFERENCE_BASE_URL = savedBase;
  });

  // 1. Mirrored dual-field frame (800 == 800 -> counted once: 2048 -> 1848)
  for (const [label, deltaObj, expectedCaps] of [
    ['mirrored', { reasoning_content: 'a'.repeat(800), reasoning: 'a'.repeat(800) }, [2048, 1848]],
    ['unmirrored', { reasoning_content: 'a'.repeat(400), reasoning: 'b'.repeat(400) }, [2048, 1848]],
  ]) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), `noevia-4031-${label}-`));
    t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
    const events = [];
    let call = 0;
    const fetch = async () => {
      call += 1;
      return call === 1
        ? sseStream([
            `data: ${JSON.stringify({ choices: [{ delta: deltaObj }] })}\n\n`,
            `data: ${JSON.stringify({ choices: [{ delta: { tool_calls: [{ index: 0, id: 'call-1', type: 'function', function: { name: 'get_current_time', arguments: '{}' } }] } }] })}\n\n`,
            'data: [DONE]\n\n',
          ])
        : sseStream([
            `data: ${JSON.stringify({ choices: [{ delta: { content: 'Done.' } }] })}\n\n`,
            'data: [DONE]\n\n',
          ]);
    };
    const { handleChat } = createChatHandler(makeDeps({
      dir,
      fetch,
      boundSchemas: [{ type: 'function', function: { name: 'get_current_time', description: 'time', parameters: { type: 'object', properties: {} } } }],
    }));
    await handleChat({}, makeRes(events), { chatId: `qa-4031-${label}`, message: 'What time is it? Explain carefully.' });
    const caps = events.filter((e) => e.type === 'meta' && e.thinkingCap !== undefined).map((e) => e.thinkingCap);
    assert.deepEqual(caps, expectedCaps, `${label}: expected caps ${JSON.stringify(expectedCaps)}, got ${JSON.stringify(caps)}`);
  }

  // 2. thinking-budget.cjs capStream: unmirrored 700+700=1400 > 1280 cuts at cap 512, mirrored 700+700=700 passes
  const makeResp = (deltaObj) => {
    const enc = new TextEncoder();
    const chunks = [
      enc.encode(`data: ${JSON.stringify({ choices: [{ delta: deltaObj }] })}\n\n`),
      enc.encode(`data: ${JSON.stringify({ choices: [{ delta: { content: 'ok' } }] })}\n\n`),
      enc.encode('data: [DONE]\n\n'),
    ];
    return { ok: true, status: 200, body: new ReadableStream({ start(c) { for (const ch of chunks) c.enqueue(ch); c.close(); } }) };
  };
  let cutUnmirrored = null;
  const rUnmirrored = thinkingBudget.capReasoning(makeResp({ reasoning_content: 'x'.repeat(700), reasoning: 'y'.repeat(700) }), {
    cap: 512,
    onCut: (reason) => { cutUnmirrored = reason; },
    retry: async () => makeResp({ content: 'forced' }),
  });
  for await (const _ of rUnmirrored.body) {}
  assert.equal(cutUnmirrored, 'cap', 'unmirrored 700+700 must cut at cap 512');

  let cutMirrored = null;
  const rMirrored = thinkingBudget.capReasoning(makeResp({ reasoning_content: 'x'.repeat(700), reasoning: 'x'.repeat(700) }), {
    cap: 512,
    onCut: (reason) => { cutMirrored = reason; },
    retry: async () => makeResp({ content: 'forced' }),
  });
  for await (const _ of rMirrored.body) {}
  assert.equal(cutMirrored, null, 'mirrored 700+700 must count once (700 <= 1280) and not cut');
});
