'use strict';
// #3567: Auto reply after a decision-model timeout must never echo the user's message word for word,
// and a required tool must not be bypassed by calling a different tool (e.g. get_current_time).
// Synthetic fixtures only; no network, no live Diary.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const { createToolGate } = require('./tool-gate.cjs');
const { createSystemOneRouter, routeSource } = require('./system-one-router.cjs');
const promptEcho = require('./prompt-echo.cjs');

const ISSUE_3567_PROMPT = [
  'QA keyboard test line one about the weather today.',
  'Line two: please list three facts about the moon.',
  'Line three keeps going so the composer grows taller than usual.',
  'Line four is here.',
  'Line five checks the send button stays reachable.',
  'Line six for extra height.',
].join('\n');

const fn = (name, properties = {}, required = []) => ({
  type: 'function',
  function: { name, description: `${name} (synthetic)`, parameters: { type: 'object', properties, required } },
});

const BOXES = [
  { id: 'core', tools: [fn('get_current_time')] },
  { id: 'web-search', tools: [fn('tavily_search', { query: { type: 'string' } }, ['query'])] },
];

const sse = (...frames) => ({
  ok: true,
  status: 200,
  body: (async function* () {
    for (const f of frames) yield Buffer.from(`data: ${JSON.stringify(f)}\n\n`);
  })(),
});
const text = (t) => sse({ choices: [{ delta: { content: t } }] });
const call = (name, args, id = 'c1') => sse({
  choices: [{ delta: { tool_calls: [{ index: 0, id, function: { name, arguments: JSON.stringify(args) } }] } }],
});

// Mirrors web/src/v2/data/chat-streams.ts visible answer accumulation (`delta` + `preamble` removal).
function visibleAnswer(events) {
  let acc = '';
  for (const ev of events) {
    if (ev.type === 'preamble' && ev.text) {
      const at = acc.lastIndexOf(ev.text);
      if (at >= 0) acc = acc.slice(0, at) + acc.slice(at + ev.text.length);
    } else if (ev.type === 'delta' && ev.text) {
      acc += ev.text;
    }
  }
  return acc.trimStart();
}

async function runAutoTimeoutTurn(t, { message, replies, requireTool = null }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-3567-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const routerLogs = [];
  const systemOneRouter = createSystemOneRouter({
    enabled: () => true,
    roles: () => ({ fast: 'fast-model', smart: 'smart-model' }),
    env: { NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '50' },
    backend: {
      supports: () => true,
      locality: 'local',
      decide: () => new Promise(() => {}),
    },
    fallback: async () => 'fast',
    log: (e) => routerLogs.push(e),
  });

  const gateLogs = [];
  const toolGate = requireTool
    ? createToolGate({
      enabled: () => true,
      decide: async () => ({ selected: requireTool, scores: { [requireTool]: 0.96, none: 0.04 }, source: 'configured' }),
      isWriteTool: () => false,
      log: (e) => gateLogs.push(e),
    })
    : null;

  const events = [];
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.end = () => { res.writableEnded = true; res.emit('finish'); };
  res.write = (chunk) => {
    for (const line of String(chunk).split('\n')) {
      if (line.startsWith('data:')) {
        try { events.push(JSON.parse(line.slice(5))); } catch { /* ignore */ }
      }
    }
  };

  const bodies = [];
  const executed = [];
  const queue = [...replies];
  const fetch = async (url, init) => {
    if (!String(url).endsWith('/chat/completions')) {
      return { ok: false, status: 404, json: async () => ({}), text: async () => '' };
    }
    bodies.push(JSON.parse(init.body));
    const next = queue.shift();
    return typeof next === 'function' ? next() : next || text('unexpected fallback');
  };

  const { handleChat } = createChatHandler({
    modelManager: {
      enabled: true,
      health: async () => ({
        ok: true,
        body: {
          all_models_loaded: [{ model_name: 'fast-model', loaded: true, recipe_options: { ctx_size: 32768 } }],
        },
      }),
    },
    reasoningEffort: require('./reasoning-effort.cjs'),
    authService: { audit() {}, diaryEnabled: () => false },
    crypto: require('node:crypto'),
    path,
    fs,
    fetch,
    HISTORY_CAP: 20,
    DEFAULT_PROVIDER_ID: 'default',
    createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: 'fixture-project', routing: 'auto', model: 'fast-model', assets: [], toolboxes: BOXES.map((b) => b.id) }),
    skillsIndexFor: () => [],
    getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid' }),
    providerHeaders: () => ({}),
    autoRoles: () => ({ fast: 'fast-model', smart: 'smart-model' }),
    visionDescriptions: new Map(),
    visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    oauthServerIds: () => new Set(),
    accountReady: () => false,
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: [],
    CONNECTOR_BOXES: new Set(),
    connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({ authn: { user: { id: 'synthetic-user', role: 'member' } }, workspace: { userId: 'synthetic-user' } }) },
    resolveTools: (project, _model, blocked) => ({
      tools: BOXES.filter((b) => project.toolboxes.includes(b.id)).flatMap((b) => b.tools).filter((x) => !blocked(x.function.name)),
      dropped: [],
    }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: (r) => ({ text: String(r) }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid',
    TOOL_RESULT_CAP: 8000,
    json: () => {},
    saveChats() {},
    endpointApproved: () => true,
    diaryHeaders: () => ({}),
    lastLoadedModel: () => null,
    classifyFastOrSmart: (msg) => systemOneRouter.classifyWithDetails(msg),
    servedCatalogue: async () => [],
    modelsInstalled: async () => [],
    missingRoles: () => [],
    staleRolesError: () => null,
    allToolboxes: () => BOXES,
    grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false,
    awaitApproval: async () => 'deny',
    recordUsage() {},
    recordToolUse() {},
    executeToolCall: async (_p, name, args) => {
      executed.push({ name, args: JSON.parse(args) });
      return 'SYNTHETIC WEATHER RESULT: clear skies';
    },
    ...(toolGate ? { toolGate } : {}),
  });

  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'fixture-chat-3567', message });
  return { bodies, executed, events, routerLogs, gateLogs };
}

const PARITY_FIXTURE = JSON.parse(
  fs.readFileSync(path.join(__dirname, '../tests/fixtures/prompt-echo-3567.v1.json'), 'utf8'),
);

test('prompt-echo: shared Node/Rust parity fixture (reformat, uppercase, quote-wrap, two-fenced-blocks, Greek sigma, NEL, BOM)', () => {
  assert.ok(PARITY_FIXTURE.cases.length >= 20, 'fixture must hold full parity matrix');
  for (const c of PARITY_FIXTURE.cases) {
    assert.equal(
      promptEcho.isUserMessageEcho(c.reply, c.user),
      c.echo,
      `case ${c.name}: expected echo=${c.echo}`,
    );
    if (typeof c.expectedNormalizedUser === 'string') {
      assert.equal(promptEcho.normalize(c.user), c.expectedNormalizedUser, `case ${c.name}: normalized user`);
    }
    if (typeof c.expectedNormalizedReply === 'string') {
      assert.equal(promptEcho.normalize(c.reply), c.expectedNormalizedReply, `case ${c.name}: normalized reply`);
    }
  }
});

test('#3567 Auto decision-model timeout: wrong tool is not executed and echoed reply is cleared and regenerated', async (t) => {
  const realAnswer = 'Three facts about the moon: it orbits Earth, drives ocean tides, and has phases. Share your city for local weather.';
  const r = await runAutoTimeoutTurn(t, {
    message: ISSUE_3567_PROMPT,
    requireTool: 'tavily_search',
    replies: [
      // Round 0 attempt 1: model calls wrong tool get_current_time despite tavily_search required
      call('get_current_time', {}, 'wrong-1'),
      // Round 0 retry: model calls required tavily_search
      call('tavily_search', { query: 'weather today' }, 'req-1'),
      // Round 1 attempt 1: model echoes the 6-line user message word for word
      text(ISSUE_3567_PROMPT),
      // Round 1 echo retry: model returns the actual answer
      text(realAnswer),
    ],
  });

  const meta = r.events.find((e) => e.type === 'meta');
  assert.equal(meta?.route, 'fast');
  assert.equal(routeSource({ wantsAuto: true, classification: { role: meta?.route, routingDecision: meta?.routingDecision }, effectiveRole: meta?.route }), 'decision_model_timeout');

  // Wrong tool must never execute and its chip must be settled notRun.
  assert.deepEqual(r.executed.map((x) => x.name), ['tavily_search']);
  const wrongResult = r.events.find((e) => e.type === 'tool_result' && e.name === 'get_current_time');
  assert.equal(wrongResult?.notRun, true);
  assert.match(wrongResult?.text || '', /^Not run: tavily_search must be called first\./);
  assert.ok(r.gateLogs.some((e) => e.event === 'gate.retry'));

  // Echoed prompt was cleared via preamble, retried with ECHO_RETRY_NOTE, and never delivered as the answer.
  assert.equal(r.bodies.length, 4);
  assert.ok(r.events.some((e) => e.type === 'preamble' && e.text === ISSUE_3567_PROMPT));
  assert.ok(r.bodies[3].messages.some((m) => m.role === 'user' && String(m.content).includes(promptEcho.ECHO_RETRY_NOTE)));
  assert.equal(visibleAnswer(r.events), realAnswer);
  assert.ok(r.events.some((e) => e.type === 'done'));
});

test('#3567 Auto decision-model timeout: persistent echo on both tries never returns the user message', async (t) => {
  const r = await runAutoTimeoutTurn(t, {
    message: ISSUE_3567_PROMPT,
    replies: [
      text(ISSUE_3567_PROMPT),
      text(ISSUE_3567_PROMPT),
    ],
  });

  const meta = r.events.find((e) => e.type === 'meta');
  assert.equal(routeSource({ wantsAuto: true, classification: { role: meta?.route, routingDecision: meta?.routingDecision }, effectiveRole: meta?.route }), 'decision_model_timeout');
  assert.equal(r.bodies.length, 2, 'bounded to one retry');
  // Strict user/assistant alternation preserved when ECHO_RETRY_NOTE is added onto the user turn.
  const roles = r.bodies[1].messages.map((m) => m.role);
  for (let i = 1; i < roles.length; i++) {
    assert.notEqual(roles[i - 1] === 'user' && roles[i] === 'user', true, `consecutive user messages: ${roles}`);
  }
  assert.equal(visibleAnswer(r.events), promptEcho.ECHO_FALLBACK_NOTE);
  assert.notEqual(visibleAnswer(r.events), ISSUE_3567_PROMPT);
  assert.ok(r.events.some((e) => e.type === 'done'));
});

test('#3567 negative: legitimate SQL reformat into a multi-line fenced block is not dropped as an echo', async (t) => {
  const sqlPrompt = 'SELECT id, name, email FROM users WHERE active = 1;';
  const sqlReply = '```sql\nSELECT id, name, email\nFROM users\nWHERE active = 1;\n```';
  const r = await runAutoTimeoutTurn(t, {
    message: sqlPrompt,
    replies: [text(sqlReply)],
  });
  assert.equal(r.bodies.length, 1, 'reformatted reply must not trigger an echo retry');
  assert.equal(r.events.some((e) => e.type === 'preamble'), false);
  assert.equal(visibleAnswer(r.events), sqlReply);
  assert.ok(r.events.some((e) => e.type === 'done'));
});
