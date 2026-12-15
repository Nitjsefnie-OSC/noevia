'use strict';
// L38 PR 6: the agent schedule tools (schedule_preview, schedule_create), the Schedules box and core's client for the
// Rust server's private schedules route. Synthetic data only; nothing is read, no account, no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const { createInternalTools, SCHEDULE_TOOL_DEFINITIONS, stripHidden } = require('./mcp-internal-tools.cjs');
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

test('control and direction characters are removed from what is sent, so the card and the saved task match', async () => {
  assert.equal(stripHidden('pay\u202Egnp.exe\u202C\u200B\u0000\u0007\tnow\nline\u2066!\uFEFF'), 'paygnp.exe\tnow\nline!');
  const seen = [];
  const defs = createInternalTools({ ...base, schedules: async (a) => { seen.push(a); return { ok: true, created: false, parsed: {} }; } });
  await defs.schedule_create.handler({ when: 'every day\u202E at 8am', task: 'water\u200B the plants\u0000', timeZone: 'UTC' });
  assert.deepEqual(seen[0], { op: 'create', when: 'every day at 8am', task: 'water the plants', timeZone: 'UTC' });
});
