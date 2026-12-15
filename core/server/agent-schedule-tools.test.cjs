'use strict';
// L38 PR 6: the agent schedule tools (schedule_preview, schedule_create), the Schedules box and core's client for the
// Rust server's private schedules route. Synthetic data only; nothing is read, no account, no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createInternalTools, SCHEDULE_TOOL_DEFINITIONS, stripHidden, cleanScheduleArgs } = require('./mcp-internal-tools.cjs');
const { neverStanding } = require('./specialist-page-save.cjs');
const { createApprovals } = require('../tests/server/approvals-reference.cjs');
const { catalogueOf, writeToolNames } = require('./mcp-internal.cjs');
const { buildToolboxManifest } = require('./mcp-toolbox-manifest.cjs');
const { createScheduleClient } = require('./agent-schedules-client.cjs');

const never = () => { throw new Error('not called'); };
const base = { cap: 8000, getProject: never, diary: never, readProjectFile: never, ragAvailable: never, search: never, writeTextFile: never, storageAccount: () => null };

test('the schedule tools are listed only when the deployment passes ports.schedules', () => {
  const without = Object.keys(createInternalTools(base));
  assert.ok(!without.includes('schedule_preview') && !without.includes('schedule_create'));
  const withTools = createInternalTools({ ...base, schedules: async () => ({ ok: true }) });
  assert.ok('schedule_preview' in withTools && 'schedule_create' in withTools);
  assert.deepEqual(Object.keys(withTools).filter((n) => !without.includes(n)).sort(), ['schedule_create', 'schedule_preview']);
});

test('schedule_create is a write (approval card), schedule_preview is a read', () => {
  const defs = createInternalTools({ ...base, schedules: async () => ({ ok: true }) });
  const writes = writeToolNames(defs);
  assert.ok(writes.has('schedule_create'));
  assert.ok(!writes.has('schedule_preview'));
  const listed = Object.fromEntries(catalogueOf(defs).map((t) => [t.name, t]));
  assert.equal(listed.schedule_create.annotations.readOnlyHint, false);
  assert.equal(listed.schedule_preview.annotations.readOnlyHint, true);
  assert.deepEqual(SCHEDULE_TOOL_DEFINITIONS.schedule_create.schema.required, ["when", "timeZone"]);
});

test('the handlers pass the words and the zone through and show the parsed result', async () => {
  const seen = [];
  const defs = createInternalTools({
    ...base,
    schedules: async (args) => {
      seen.push(args);
      return args.op === 'create'
        ? { ok: true, created: true, schedule: { description: 'Every weekday at 08:00', timezone: 'America/New_York', nextRun: 'Wed 16 Dec 2026, 08:00 EST' } }
        : { ok: true, created: false, parsed: { confirmation: 'Every weekday at 08:00 (America/New_York): "water the plants". First run Wed 16 Dec 2026, 08:00 EST.', nextRun: 'Wed 16 Dec 2026, 08:00 EST' } };
    },
  });
  const preview = await defs.schedule_preview.handler({ when: ' every weekday at 8 ', task: 'water the plants', timeZone: 'America/New_York' });
  assert.deepEqual(seen[0], { op: 'preview', when: 'every weekday at 8', task: 'water the plants', timeZone: 'America/New_York' });
  assert.match(preview, /Every weekday at 08:00/);
  assert.match(preview, /Wed 16 Dec 2026, 08:00 EST/);
  assert.match(preview, /Nothing is saved until schedule_create is approved/);
  const made = await defs.schedule_create.handler({ when: 'every weekday at 8', task: 'water the plants', timeZone: 'America/New_York' });
  assert.equal(seen[1].op, 'create');
  assert.equal(seen[1].timeZone, 'America/New_York');
  assert.match(made, /^Scheduled: Every weekday at 08:00 \(America\/New_York\)\. Next run Wed 16 Dec 2026, 08:00 EST\./);
});

test('an unclear phrase is explained to the model, with what would settle it, and nothing is claimed as scheduled', async () => {
  const defs = createInternalTools({
    ...base,
    schedules: async () => ({ ok: false, code: 'ambiguous', error: 'Did you mean morning or evening?', suggestions: ['at 6am', 'at 6pm'] }),
  });
  const text = await defs.schedule_create.handler({ when: 'every day at 6', timeZone: 'UTC' });
  assert.match(text, /^Nothing was scheduled\. Did you mean morning or evening\?/);
  assert.match(text, /at 6am \/ at 6pm/);
  assert.doesNotMatch(text, /Scheduled:/);
});

test('an empty time is refused before the port is asked, and an unreadable answer is an error', async () => {
  let asked = 0;
  const defs = createInternalTools({ ...base, schedules: async () => { asked += 1; return null; } });
  await assert.rejects(defs.schedule_preview.handler({ when: '   ' }), /when must not be empty/);
  assert.equal(asked, 0);
  await assert.rejects(defs.schedule_preview.handler({ when: 'every day at 7am', timeZone: 'UTC' }), /not available/);
});

test('the zone is required and shown, and nothing is cut: a task over the server limit is refused', async () => {
  const seen = [];
  const defs = createInternalTools({ ...base, schedules: async (a) => { seen.push(a); return { ok: true, created: false, parsed: {} }; } });
  for (const name of ['schedule_preview', 'schedule_create']) {
    assert.deepEqual(defs[name].schema.required, ['when', 'timeZone']);
    await assert.rejects(defs[name].handler({ when: 'every day at 7am' }), /timeZone is required/);
    await assert.rejects(defs[name].handler({ when: 'every day at 7am', timeZone: '  ' }), /timeZone is required/);
  }
  assert.equal(seen.length, 0, 'the server is never asked without a zone');
  assert.match(defs.schedule_create.schema.properties.timeZone.description, /approval card/);
  // Up to the server's own limit passes through whole; beyond it is refused, not cut.
  const long = 'x'.repeat(8192);
  await defs.schedule_create.handler({ when: 'every day at 7am', task: long, timeZone: 'UTC' });
  assert.equal(seen[0].task.length, 8192);
  await assert.rejects(defs.schedule_create.handler({ when: 'every day at 7am', task: long + 'x', timeZone: 'UTC' }), /task is too long/);
  await assert.rejects(defs.schedule_create.handler({ when: 'x'.repeat(601), timeZone: 'UTC' }), /when is too long/);
});

test('the Schedules box exists only when the tools are offered, and only the preview is a read', () => {
  const off = buildToolboxManifest({ diaryMcpWrite: false });
  assert.ok(!off.some((b) => b.id === 'schedules'));
  const on = buildToolboxManifest({ diaryMcpWrite: false, scheduleTools: true });
  const box = on.find((b) => b.id === 'schedules');
  assert.deepEqual(box.tools, ['schedule_preview', 'schedule_create']);
  assert.deepEqual(box.reads, ['schedule_preview']);
  assert.equal(box.server, 'noevia');
  assert.throws(() => buildToolboxManifest({ diaryMcpWrite: false, scheduleTools: 'yes' }), /scheduleTools must be a boolean/);
  // Every other box is exactly as it was.
  assert.deepEqual(on.filter((b) => b.id !== 'schedules'), off);
});

const TOKEN = 'x'.repeat(40);
const fakeFetch = (reply, seen = []) => async (url, init) => {
  seen.push({ url, init });
  return new Response(JSON.stringify(reply.body), { status: reply.status || 200, headers: { 'content-type': 'application/json' } });
};

test('the client posts to the private route with the store token and the signed-in account', async () => {
  const seen = [];
  const ask = createScheduleClient({ port: 4321, token: TOKEN, fetchImpl: fakeFetch({ body: { ok: true, created: false, parsed: {} } }, seen) });
  const out = await ask({ userId: 'u-1', op: 'preview', when: 'every Monday 9:30', timeZone: 'Europe/London' });
  assert.equal(out.ok, true);
  assert.equal(seen[0].url, 'http://127.0.0.1:4321/v1/agent-schedules');
  assert.equal(seen[0].init.headers['x-noevia-store-token'], TOKEN);
  assert.deepEqual(JSON.parse(seen[0].init.body), { user: 'u-1', op: 'preview', when: 'every Monday 9:30', timeZone: 'Europe/London' });
});

test('the client refuses without an account or a configured route, and on any answer it cannot trust', async () => {
  const good = fakeFetch({ body: { ok: true } });
  await assert.rejects(createScheduleClient({ port: 4321, token: TOKEN, fetchImpl: good })({ op: 'preview', when: 'x' }), /no signed-in account/);
  await assert.rejects(createScheduleClient({ port: 0, token: TOKEN, fetchImpl: good })({ userId: 'u', op: 'preview', when: 'x' }), /not available/);
  await assert.rejects(createScheduleClient({ port: 4321, token: 'short', fetchImpl: good })({ userId: 'u', op: 'preview', when: 'x' }), /not available/);
  await assert.rejects(createScheduleClient({ port: 4321, token: TOKEN, fetchImpl: fakeFetch({ status: 401, body: { error: 'unauthorized' } }) })({ userId: 'u', op: 'preview', when: 'x' }), /not available/);
  await assert.rejects(createScheduleClient({ port: 4321, token: TOKEN, fetchImpl: fakeFetch({ body: { nope: 1 } }) })({ userId: 'u', op: 'preview', when: 'x' }), /not available/);
  await assert.rejects(createScheduleClient({ port: 4321, token: TOKEN, fetchImpl: async () => { throw new Error('down'); } })({ userId: 'u', op: 'preview', when: 'x' }), /not available/);
});

test('schedule_create is never standing-approved: not by "Allow for this chat", not by a policy of allow', () => {
  assert.equal(neverStanding('schedule_create'), true);
  assert.equal(neverStanding('schedule_preview'), false, 'the read is not asked about');
  assert.equal(neverStanding('diary_append'), false, 'other writes keep their usual approvals');
  // approve_all on its card approves that call and stores no chat grant, even with a full binding (as the page save).
  const gate = createApprovals();
  const binding = { user: 'u', scope: 'proj-1', canonicalChatId: 'c', context: { holder: { kind: 'project', id: 'proj-1' } } };
  const waiting = gate.awaitApproval({ id: 'ap-s1', userId: 'u', chatId: 'c', scope: 'proj-1', binding, abortSignal: new AbortController().signal, once: neverStanding('schedule_create') });
  assert.equal(gate.pendingApprovals.get('ap-s1').decide('approve_all'), true);
  return waiting.then((answer) => {
    assert.equal(answer, 'approve');
    assert.equal(gate.chatWideApproved('u', 'c', 'proj-1', binding), false, 'no standing grant came of it');
  });
});

test('control, direction and Unicode tag characters (U+E0000-U+E007F) are removed from what is sent', async () => {
  const tagIgnore = '\u{E0049}\u{E0047}\u{E004E}\u{E004F}\u{E0052}\u{E0045}';
  assert.equal(stripHidden(`pay\u202Egnp.exe\u202C\u200B\u0000\u0007\tnow\nline\u2066!\uFEFF\u{E0000}${tagIgnore}\u{E007F}`), 'paygnp.exe\tnow\nline!');
  assert.equal(stripHidden(tagIgnore), '');
  const seen = [];
  const defs = createInternalTools({ ...base, schedules: async (a) => { seen.push(a); return { ok: true, created: false, parsed: {} }; } });
  await defs.schedule_create.handler({ when: `every day\u202E at 8am${tagIgnore}`, task: `water\u200B the plants\u0000${tagIgnore}`, timeZone: 'UTC' });
  assert.deepEqual(seen[0], { op: 'create', when: 'every day at 8am', task: 'water the plants', timeZone: 'UTC' });
  // An all-tag task strips to empty (never forwarded as invisible tag codepoints).
  await defs.schedule_create.handler({ when: 'every day at 8am', task: tagIgnore, timeZone: 'UTC' });
  assert.equal(seen[1].task, undefined);
});

test('cleanScheduleArgs strips literal and JSON-escaped hidden chars for schedule tools only', () => {
  const escaped = '{"when":"every day\\u202e at 8am","task":"pay \\u202egnp.exe\\u202c\\u200b\\udb40\\udc49","timeZone":"UTC"}';
  assert.equal(
    cleanScheduleArgs('schedule_create', escaped),
    '{"when":"every day at 8am","task":"pay gnp.exe","timeZone":"UTC"}',
  );
  assert.equal(
    cleanScheduleArgs('schedule_preview', escaped),
    '{"when":"every day at 8am","task":"pay gnp.exe","timeZone":"UTC"}',
  );
  // Malformed JSON still has raw hidden characters stripped.
  assert.equal(cleanScheduleArgs('schedule_create', '{"task":"pay \u202Egnp.exe\u{E0049}'), '{"task":"pay gnp.exe');
  // Non-schedule tools are returned byte-for-byte unchanged.
  assert.equal(cleanScheduleArgs('write_file', escaped), escaped);
});

test('chat.cjs strips hidden chars (RLO, ZWSP, tags) before emitting tool_pending so card text equals saved text', async (t) => {
  const fs = require('node:fs');
  const path = require('node:path');
  const os = require('node:os');
  const { EventEmitter } = require('node:events');
  const { createChatHandler } = require('./chat.cjs');
  const { createToolExchange } = require('./tool-exchange.cjs');
  const { createVisionProbe } = require('./vision.cjs');

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-sched-card-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const tagIgnore = '\u{E0049}\u{E0047}\u{E004E}\u{E004F}\u{E0052}\u{E0045}';
  const dirtyWhen = `every day\u202E at 8am${tagIgnore}`;
  const dirtyTask = `pay \u202Egnp.exe\u202C\u200B${tagIgnore}`;
  const rawArgs = JSON.stringify({ when: dirtyWhen, task: dirtyTask, timeZone: 'UTC' });

  const stream = (...frames) => ({ ok: true, body: (async function* () { for (const f of frames) yield Buffer.from('data: ' + JSON.stringify(f) + '\n\n'); })() });
  const events = [];
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = (line) => { if (typeof line === 'string' && line.startsWith('data: ')) events.push(JSON.parse(line.slice(6))); };
  res.end = () => { res.writableEnded = true; res.emit('finish'); };

  const saved = [];
  const defs = createInternalTools({
    ...base,
    schedules: async (payload) => {
      saved.push(payload);
      return {
        ok: true,
        created: payload.op === 'create',
        schedule: { description: 'Every day at 08:00', timezone: payload.timeZone, nextRun: 'Wed 16 Dec 2026, 08:00 UTC' },
        parsed: { confirmation: `Every day at 08:00 (${payload.timeZone}): "${payload.task}".`, nextRun: 'Wed 16 Dec 2026, 08:00 UTC' },
      };
    },
  });

  let round = 0;
  const fetch = async () => {
    round += 1;
    if (round === 1) {
      return stream({
        choices: [{
          delta: {
            tool_calls: [
              { index: 0, id: 'call-prev', function: { name: 'schedule_preview', arguments: rawArgs } },
              { index: 1, id: 'call-sched', function: { name: 'schedule_create', arguments: rawArgs } },
            ],
          },
        }],
      });
    }
    return stream({ choices: [{ delta: { content: 'Done.' } }] });
  };

  const openedCards = [];
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {} }, crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [] }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(['gdrive']), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({ workspace: { userId: 'synthetic-user' } }) },
    resolveTools: () => ({
      tools: [
        { type: 'function', function: { name: 'schedule_preview', parameters: { type: 'object' } } },
        { type: 'function', function: { name: 'schedule_create', parameters: { type: 'object' } } },
      ],
      dropped: [],
    }),
    isWriteTool: (n) => n === 'schedule_create',
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: (x) => ({ text: x }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [], grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: async () => true, recordUsage() {}, recordToolUse() {},
    openApproval: async (req) => { openedCards.push(req); req.onCard?.(true); return true; },
    awaitApproval: async () => 'approve',
    executeToolCall: async (_project, name, argsStr) => defs[name].handler(JSON.parse(argsStr)),
  });

  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'fixture-chat', message: 'Schedule this.' });

  const pending = events.find((e) => e.type === 'tool_pending' && e.name === 'schedule_create');
  assert.ok(pending, `approval card must be shown for schedule_create even under allow + chatWideApproved; events=${JSON.stringify(events)}`);
  assert.equal(pending.once, true);
  for (const ch of ['\u202E', '\u202C', '\u200B', '\u{E0049}']) {
    assert.ok(!pending.args.includes(ch), `tool_pending.args must not contain ${JSON.stringify(ch)}`);
    assert.ok(!openedCards[0].card.args.includes(ch), `registry card must not contain ${JSON.stringify(ch)}`);
  }
  const createSaved = saved.find((s) => s.op === 'create');
  const previewSaved = saved.find((s) => s.op === 'preview');
  assert.ok(createSaved && previewSaved);
  const cardParsed = JSON.parse(pending.args);
  assert.equal(cardParsed.task, createSaved.task);
  assert.equal(cardParsed.when, createSaved.when);
  assert.equal(cardParsed.task, 'pay gnp.exe');
  assert.equal(cardParsed.when, 'every day at 8am');

  // Streamed `tool` chips for both schedule_preview and schedule_create are clean too.
  for (const ev of events.filter((e) => e.type === 'tool')) {
    for (const ch of ['\u202E', '\u202C', '\u200B', '\u{E0049}']) {
      assert.ok(!ev.args.includes(ch), `tool event for ${ev.name} must not contain hidden char`);
    }
  }
});
