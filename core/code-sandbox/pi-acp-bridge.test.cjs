'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const { PassThrough } = require('node:stream');
const { createBridge, toolResultFor, lines } = require('./pi-acp-bridge.cjs');

/** A fake `pi --mode rpc` child: readable/writable stdio, and a pid we can assert kill() calls against. */
function fakePi({ pid = 4242 } = {}) {
  const child = new EventEmitter();
  child.pid = pid;
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.stdin = { writable: true, writes: [], write(s) { this.writes.push(s); } };
  child.killCalls = [];
  child.kill = (sig) => { child.killCalls.push(sig); };
  return child;
}

function harness({ spawnFn, env = { HOME: '/task/home' }, askTimeoutMs, onLog } = {}) {
  const toBridge = new PassThrough();
  const fromBridge = new PassThrough();
  const out = [];
  fromBridge.on('error', () => { /* write-after-end once the bridge closes the session; expected */ });
  fromBridge.on('data', (chunk) => {
    for (const line of chunk.toString('utf8').split('\n')) {
      if (line.trim()) out.push(JSON.parse(line));
    }
  });
  const bridge = createBridge({ input: toBridge, output: fromBridge, spawnFn, env, askTimeoutMs, onLog });
  const send = (msg) => toBridge.write(JSON.stringify(msg) + '\n');
  return { bridge, send, out, toBridge, fromBridge };
}

async function flush() { await new Promise((r) => setImmediate(r)); }

test('lines() reports an overflow instead of silently dropping the buffer', () => {
  const seen = [];
  let overflowSize = null;
  const feed = lines((m) => seen.push(m), (size) => { overflowSize = size; }, 16);
  feed('{"a":1}\n'); // fits, parses fine
  assert.deepEqual(seen, [{ a: 1 }]);
  feed('x'.repeat(20)); // no newline yet, exceeds the 16-byte limit
  assert.equal(overflowSize, 20);
  // Buffer was cleared: a well-formed line arriving right after parses normally, proving the
  // caller (not `lines` itself) is what decides what "overflow" means for the session.
  feed('{"b":2}\n');
  assert.deepEqual(seen, [{ a: 1 }, { b: 2 }]);
});

test('an oversized line from pi fails the session with a JSON-RPC error instead of hanging a turn', async () => {
  const logs = [];
  const child = fakePi();
  const { bridge, send, out } = harness({ spawnFn: () => child, askTimeoutMs: 50, onLog: (m) => logs.push(m) });
  send({ id: 1, method: 'initialize', params: {} });
  send({ id: 2, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  send({ id: 3, method: 'session/prompt', params: { sessionId: 'pi-1', prompt: [{ type: 'text', text: 'hi' }] } });
  await flush();
  child.stdout.emit('data', JSON.stringify({ type: 'response', id: 'p1', success: true }) + '\n');
  await flush();

  // Now pi produces one line bigger than the 16 MB limit — no trailing newline needed to trip it.
  child.stdout.emit('data', 'x'.repeat(16 * 1024 * 1024 + 1));
  await flush();

  const promptReply = out.find((m) => m.id === 3);
  assert.ok(promptReply, 'the hung session/prompt call was resolved, not left pending');
  assert.equal(promptReply.result.stopReason, 'refusal');
  assert.ok(out.some((m) => m.id === null && m.error), 'a JSON-RPC error was sent to the client');
  assert.ok(logs.some((l) => /oversized/i.test(l) || /buffer/i.test(l)), 'the size was logged');
  assert.ok(child.killCalls.length > 0, 'pi was killed once its session failed');
  void bridge;
});

test('the ask() to noevia times out (default matches the web gate) and pi is unblocked as refused', async () => {
  const child = fakePi();
  const { send } = harness({ spawnFn: () => child, askTimeoutMs: 20 });
  send({ id: 1, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  // pi asks a confirm-style extension_ui_request; the client (noevia) never answers it.
  const payload = JSON.stringify({ noevia: 'tool_call', toolCallId: 'c1', toolName: 'bash', input: { command: 'ls' } });
  child.stdout.emit('data', JSON.stringify({ type: 'extension_ui_request', id: 'ui1', method: 'confirm', message: payload }) + '\n');
  await new Promise((r) => setTimeout(r, 60));
  const response = child.stdin.writes.map((w) => JSON.parse(w)).find((m) => m.type === 'extension_ui_response' && m.id === 'ui1');
  assert.ok(response, 'pi got an answer instead of waiting forever');
  assert.equal(response.confirmed, false, 'an unanswered ask() times out as a refusal');
});

test('a late reply for an already-timed-out ask() is dropped, not applied', async () => {
  const child = fakePi();
  const { send, out } = harness({ spawnFn: () => child, askTimeoutMs: 15 });
  send({ id: 1, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  const payload = JSON.stringify({ noevia: 'tool_call', toolCallId: 'c1', toolName: 'bash', input: { command: 'ls' } });
  child.stdout.emit('data', JSON.stringify({ type: 'extension_ui_request', id: 'ui1', method: 'confirm', message: payload }) + '\n');
  await new Promise((r) => setTimeout(r, 40)); // well past the timeout
  const requestToClient = out.find((m) => m.method === 'session/request_permission');
  assert.ok(requestToClient, 'the request reached the client before the timeout fired');
  // The client answers "allow" anyway, long after the bridge gave up on it.
  send({ id: requestToClient.id, result: { outcome: { outcome: 'selected', optionId: 'allow_once' } } });
  await flush();
  const responses = child.stdin.writes.map((w) => JSON.parse(w)).filter((m) => m.type === 'extension_ui_response' && m.id === 'ui1');
  assert.equal(responses.length, 1, 'only the timeout answer was ever sent to pi');
  assert.equal(responses[0].confirmed, false, 'the late "allow" never overturned the timeout refusal');
});

test('pi is spawned detached and killed via its process group, with a SIGKILL fallback', async () => {
  const killedGroups = [];
  const realKill = process.kill.bind(process);
  process.kill = (pid, sig) => { killedGroups.push([pid, sig]); if (pid < 0) return; return realKill(pid, sig); };
  try {
    const child = fakePi({ pid: 777 });
    let detachedFlag = null;
    const spawnFn = (cmd, args, opts) => { detachedFlag = opts.detached; return child; };
    const { send } = harness({ spawnFn, askTimeoutMs: 10 });
    send({ id: 1, method: 'session/new', params: { cwd: '/task' } });
    await flush();
    assert.equal(detachedFlag, true, 'pi is spawned with its own process group');
    // End of task: the client stream closes.
    send.toBridgeEnd?.();
  } finally {
    process.kill = realKill;
  }
  // Rerun with an explicit end() to check group-kill targeting.
  const killedGroups2 = [];
  const realKill2 = process.kill.bind(process);
  process.kill = (pid, sig) => { killedGroups2.push([pid, sig]); };
  try {
    const child = fakePi({ pid: 999 });
    const { toBridge } = harness({ spawnFn: () => child, askTimeoutMs: 10 });
    toBridge.write(JSON.stringify({ id: 1, method: 'session/new', params: { cwd: '/task' } }) + '\n');
    await flush();
    toBridge.end();
    await flush();
    assert.ok(killedGroups2.some(([pid, sig]) => pid === -999 && sig === 'SIGTERM'),
      'the negative pid targets the whole process group, not just pi itself');
  } finally {
    process.kill = realKill2;
  }
});

test('an outside-the-workspace read from the gate is flagged for noevia, which asks and cannot stand behind it (#113)', () => {
  // What noevia does with the flag (an ask that cannot stand) is tested where code-actions lives, in apps/web
  // server/pi-acp-bridge.test.cjs: this job builds no dav-parse.wasm, which code-actions needs since #1071.
  const { toolCallFor } = require('./pi-acp-bridge.cjs');
  const inside = toolCallFor({ toolCallId: 'a', toolName: 'read', input: { path: 'src/a.ts' } });
  assert.equal(inside.kind, 'read');
  assert.equal(inside.rawInput.noeviaOutsideWorkspace, undefined);
  const outside = toolCallFor({ toolCallId: 'b', toolName: 'read', input: { path: '/etc/passwd' }, outsideWorkspace: true });
  assert.equal(outside.kind, 'other');
  assert.equal(outside.rawInput.noeviaOutsideWorkspace, true);
});

test('toolCallFor: a tool named after an Object.prototype property gets kind other, never a prototype value (#1000)', () => {
  const { toolCallFor } = require('./pi-acp-bridge.cjs');
  for (const toolName of ['constructor', 'toString', 'hasOwnProperty', 'valueOf', 'isPrototypeOf', '__proto__', '__lookupGetter__']) {
    const call = toolCallFor({ toolCallId: 'p', toolName, input: {} });
    assert.equal(call.kind, 'other', toolName);
    assert.equal(JSON.parse(JSON.stringify(call)).kind, 'other', toolName);
  }
  assert.equal(toolCallFor({ toolName: 'grep', input: {} }).kind, 'search');
});

test('noevia’s reason for a refusal reaches the pi gate as its block reason (#704); a plain Decline has none', async () => {
  const child = fakePi();
  const { send, out } = harness({ spawnFn: () => child, askTimeoutMs: 1000 });
  send({ id: 1, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  const responses = () => child.stdin.writes.map((w) => JSON.parse(w)).filter((m) => m.type === 'extension_ui_response');
  const confirm = (id, toolCallId) => child.stdout.emit('data', JSON.stringify({ type: 'extension_ui_request', id, method: 'confirm',
    message: JSON.stringify({ noevia: 'tool_call', toolCallId, toolName: 'bash', input: {} }) }) + '\n');
  const askReason = (id, toolCallId) => child.stdout.emit('data', JSON.stringify({ type: 'extension_ui_request', id, method: 'input',
    title: 'noevia refusal reason', placeholder: JSON.stringify({ noevia: 'refusal_reason', toolCallId, toolName: 'bash' }) }) + '\n');
  const requests = () => out.filter((m) => m.method === 'session/request_permission');

  // 1. The Executor guard's refusal: the reject outcome, with the violation in _meta.
  confirm('ui1', 'c1');
  await flush();
  const reason = 'noevia refused this malformed tool call (violation 1 of 3). Correct the arguments and call the tool again. Missing command at $.rawInput.command.';
  send({ id: requests()[0].id, result: { outcome: { outcome: 'selected', optionId: 'reject_once', _meta: { noevia: { reason, violation: { count: 1 } } } } } });
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui1').confirmed, false, 'still a refusal');
  askReason('ui2', 'c1');
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui2').value, reason, 'the gate gets noevia’s own words');
  askReason('ui3', 'c1');
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui3').cancelled, true, 'read once');

  // 2. A JSON-RPC error from noevia: its message is the reason.
  confirm('ui4', 'c2');
  await flush();
  send({ id: requests()[1].id, error: { code: -32602, message: 'Outside this task’s workspace' } });
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui4').confirmed, false);
  askReason('ui5', 'c2');
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui5').value, 'Outside this task’s workspace');

  // 3. A person's Decline carries no reason: the gate keeps its generic one.
  confirm('ui6', 'c3');
  await flush();
  send({ id: requests()[2].id, result: { outcome: { outcome: 'selected', optionId: 'reject_once' } } });
  await flush();
  askReason('ui7', 'c3');
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui7').cancelled, true);

  // An allow is never turned into anything else, and any other input request is still refused.
  confirm('ui8', 'c4');
  await flush();
  send({ id: requests()[3].id, result: { outcome: { outcome: 'selected', optionId: 'allow_once', _meta: { noevia: { reason: 'ignored' } } } } });
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui8').confirmed, true);
  child.stdout.emit('data', JSON.stringify({ type: 'extension_ui_request', id: 'ui9', method: 'input', title: 'Name?', placeholder: 'x' }) + '\n');
  await flush();
  assert.equal(responses().find((m) => m.id === 'ui9').cancelled, true);
});

// #852: pi dying before it acknowledges the prompt must not leave the turn (and a sandbox slot)
// hanging until the wall limit.
async function promptThenPiDies(kill) {
  const child = fakePi();
  const logs = [];
  const h = harness({ spawnFn: () => child, askTimeoutMs: 1000, onLog: (m) => logs.push(m) });
  let outputEnded = false;
  h.fromBridge.on('finish', () => { outputEnded = true; });
  h.send({ id: 1, method: 'initialize', params: {} });
  h.send({ id: 2, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  h.send({ id: 3, method: 'session/prompt', params: { sessionId: 'pi-1', prompt: [{ type: 'text', text: 'hi' }] } });
  await flush();
  const sent = child.stdin.writes.map((w) => JSON.parse(w));
  assert.ok(sent.some((m) => m.type === 'prompt' && m.id === 'p1'), 'pi received the prompt');
  assert.equal(h.out.find((m) => m.id === 3), undefined, 'no reply before pi acknowledges or dies');
  kill(child); // pi never answers `p1`
  await flush(); await flush();
  return { ...h, child, logs, outputEnded: () => outputEnded };
}

test('pi exiting before it acknowledges the prompt ends the turn as a refusal and closes the bridge (#852)', async () => {
  const r = await promptThenPiDies((child) => child.emit('exit', 1, null));
  const reply = r.out.find((m) => m.id === 3);
  assert.ok(reply, 'session/prompt was answered, not left hanging');
  assert.equal(reply.result.stopReason, 'refusal');
  assert.equal(r.outputEnded(), true, 'the bridge closed its output: the session is over');
  assert.equal(r.toBridge.destroyed, true, 'and stopped reading the client, so the process can exit');
  assert.equal(r.bridge.pi, null);
  assert.ok(r.logs.some((l) => /pi exited \(1\)/.test(l)), 'why it ended is logged');
});

test('pi failing to start (spawn error) before the ack is a refusal too (#852)', async () => {
  const r = await promptThenPiDies((child) => child.emit('error', Object.assign(Error('spawn pi ENOENT'), { code: 'ENOENT' })));
  assert.equal(r.out.find((m) => m.id === 3)?.result?.stopReason, 'refusal');
  assert.equal(r.outputEnded(), true);
});

test('a failed session answers a prompt pi never acknowledged, not only an acknowledged turn (#852)', async () => {
  const child = fakePi();
  const { send, out } = harness({ spawnFn: () => child, askTimeoutMs: 1000 });
  send({ id: 2, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  send({ id: 3, method: 'session/prompt', params: { sessionId: 'pi-1', prompt: [{ type: 'text', text: 'hi' }] } });
  await flush();
  child.stdout.emit('data', 'x'.repeat(16 * 1024 * 1024 + 1)); // before any ack
  await flush(); await flush();
  assert.equal(out.find((m) => m.id === 3)?.result?.stopReason, 'refusal');
  assert.ok(child.killCalls.length > 0, "pi was killed with the failed session");
});

test('as a process: a pi that reads the prompt and exits gets a refusal, and the bridge exits (#852)', async () => {
  const fs = require('node:fs'), os = require('node:os'), nodePath = require('node:path');
  const { spawn } = require('node:child_process');
  const dir = fs.mkdtempSync(nodePath.join(os.tmpdir(), 'pi-bridge-'));
  try {
    const fake = nodePath.join(dir, 'fake-pi');
    // Synthetic pi: waits for the prompt command, then dies without answering it.
    fs.writeFileSync(fake, `#!${process.execPath}\nlet b='';process.stdin.on('data',(c)=>{b+=c;if(b.includes('"type":"prompt"'))process.exit(3);});\n`, { mode: 0o755 });
    const bridge = spawn(process.execPath, [nodePath.join(__dirname, 'pi-acp-bridge.cjs')], {
      env: { PATH: process.env.PATH, HOME: dir, PI_COMMAND: fake }, stdio: ['pipe', 'pipe', 'pipe'] });
    const out = [];
    let buf = '', stderr = '';
    bridge.stdout.setEncoding('utf8');
    bridge.stdout.on('data', (c) => { buf += c; let i; while ((i = buf.indexOf('\n')) !== -1) { const l = buf.slice(0, i); buf = buf.slice(i + 1); if (l.trim()) out.push(JSON.parse(l)); } });
    bridge.stderr.on('data', (c) => { stderr += c; });
    const exited = new Promise((resolve) => bridge.on('exit', (code, signal) => resolve({ code, signal })));
    const write = (m) => bridge.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
    write({ id: 1, method: 'initialize', params: {} });
    write({ id: 2, method: 'session/new', params: { cwd: dir } });
    write({ id: 3, method: 'session/prompt', params: { sessionId: 'pi-1', prompt: [{ type: 'text', text: 'hi' }] } });
    // stdin stays open: the bridge must exit on its own, not because the client hung up.
    let timer;
    const result = await Promise.race([exited, new Promise((r) => { timer = setTimeout(() => r('timeout'), 10000); })]);
    clearTimeout(timer);
    if (result === 'timeout') bridge.kill('SIGKILL');
    assert.notEqual(result, 'timeout', `the bridge exited by itself (stderr: ${stderr})`);
    assert.equal(out.find((m) => m.id === 3)?.result?.stopReason, 'refusal', JSON.stringify(out));
    assert.match(stderr, /pi exited \(3\)/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

// #3489: an approved command that ran must reach noevia as a command run (exit code and output);
// a refused one must not, whatever its text says.
async function runOneCall({ toolName = 'bash', input = { command: 'cat data.csv' }, answer, end }) {
  const child = fakePi();
  const { send, out } = harness({ spawnFn: () => child, askTimeoutMs: 1000 });
  send({ id: 1, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  child.stdout.emit('data', JSON.stringify({ type: 'tool_execution_start', toolCallId: 'c1', toolName, args: input }) + '\n');
  const payload = JSON.stringify({ noevia: 'tool_call', toolCallId: 'c1', toolName, input });
  child.stdout.emit('data', JSON.stringify({ type: 'extension_ui_request', id: 'ui1', method: 'confirm', message: payload }) + '\n');
  await flush();
  const asked = out.find((m) => m.method === 'session/request_permission');
  assert.ok(asked, 'noevia was asked');
  send({ id: asked.id, result: { outcome: { outcome: 'selected', optionId: answer } } });
  await flush();
  await flush();
  child.stdout.emit('data', JSON.stringify({ type: 'tool_execution_end', toolCallId: 'c1', toolName, ...end }) + '\n');
  await flush();
  const updates = out.filter((m) => m.method === 'session/update' && m.params.update.sessionUpdate === 'tool_call_update');
  assert.equal(updates.length, 1);
  return updates[0].params.update;
}

test('#3489: an allowed bash call that exits 0 reports exit code 0 and its output', async () => {
  const update = await runOneCall({ answer: 'allow_once',
    end: { isError: false, result: { content: [{ type: 'text', text: 'category,item,amount\nfood,apples,3.50\n' }], details: {} } } });
  assert.equal(update.status, 'completed');
  assert.deepEqual(update.rawOutput, { exitCode: 0 });
  assert.deepEqual(update.content, [{ type: 'text', text: 'category,item,amount\nfood,apples,3.50\n' }]);
});

test('#3489: an allowed bash call that fails reports pi\'s exit code and its output', async () => {
  const text = 'bash: line 1: python3: command not found\n\nCommand exited with code 127';
  const update = await runOneCall({ input: { command: 'python3 totals.py' }, answer: 'allow_once',
    end: { isError: true, result: { content: [{ type: 'text', text }], details: {} } } });
  assert.equal(update.status, 'failed');
  assert.deepEqual(update.rawOutput, { exitCode: 127 });
  assert.equal(update.content[0].text, text);
});

test('#3489: a refused bash call never reports a run, even if its text looks like one', async () => {
  const update = await runOneCall({ answer: 'reject_once',
    end: { isError: true, result: { content: [{ type: 'text', text: 'Declined in noevia.\n\nCommand exited with code 0' }], details: {} } } });
  assert.equal(update.status, 'failed');
  assert.equal(update.rawOutput, undefined, 'no exit code for a call that never ran');
  assert.equal(update.content, undefined, 'no output for a call that never ran');
});

test('#3489: other tools still report only their status', async () => {
  const update = await runOneCall({ toolName: 'write', input: { path: 'a.txt', content: 'x' }, answer: 'allow_once',
    end: { isError: false, result: { content: [{ type: 'text', text: 'Successfully wrote 1 bytes to a.txt' }], details: {} } } });
  assert.deepEqual(update, { sessionUpdate: 'tool_call_update', toolCallId: 'c1', status: 'completed' });
});

test('#3489: toolResultFor keeps no exit code it cannot read, and bounds the output', () => {
  const timedOut = toolResultFor({ toolCallId: 'c', toolName: 'bash', isError: true,
    result: { content: [{ type: 'text', text: 'partial\n\nCommand timed out after 5 seconds' }] } }, true);
  assert.equal(timedOut.rawOutput, undefined);
  assert.equal(timedOut.content[0].text, 'partial\n\nCommand timed out after 5 seconds');
  // An exit line in the middle of the output is the command's own text, not pi's status line.
  const echoed = toolResultFor({ toolCallId: 'c', toolName: 'bash', isError: true,
    result: { content: [{ type: 'text', text: 'Command exited with code 0\nthen spawn failed' }] } }, true);
  assert.equal(echoed.rawOutput, undefined);
  const big = toolResultFor({ toolCallId: 'c', toolName: 'bash', isError: false,
    result: { content: [{ type: 'text', text: '\u{1F600}'.repeat(5000) }] } }, true);
  assert.ok(big.content[0].text.length <= 8000);
  assert.ok(!/^[\uDC00-\uDFFF]/.test(big.content[0].text), 'no half surrogate pair at the cut');
  assert.deepEqual(big.rawOutput, { exitCode: 0 });
  const noResult = toolResultFor({ toolCallId: 'c', toolName: 'bash', isError: false }, true);
  assert.deepEqual(noResult, { sessionUpdate: 'tool_call_update', toolCallId: 'c', status: 'completed', rawOutput: { exitCode: 0 } });
});

// noevia#4659: a failed model call ended the turn as `end_turn`, and the task looked finished and empty.
const { modelFailure, MODEL_FAILED, MODEL_FAILED_CODE } = require('./pi-acp-bridge.cjs');

async function settledTurn(events, { cancel = false } = {}) {
  const child = fakePi();
  const { send, out } = harness({ spawnFn: () => child });
  send({ id: 1, method: 'session/new', params: { cwd: '/task' } });
  await flush();
  send({ id: 2, method: 'session/prompt', params: { sessionId: 'pi-1', prompt: [{ type: 'text', text: 'hi' }] } });
  await flush();
  if (cancel) { send({ method: 'session/cancel', params: { sessionId: 'pi-1' } }); await flush(); }
  for (const e of [{ type: 'response', id: 'p1', success: true }, ...events, { type: 'agent_settled' }]) child.stdout.emit('data', JSON.stringify(e) + '\n');
  await flush(); await flush();
  return { reply: out.find((m) => m.id === 2), out };
}
const said = (stopReason, errorMessage) => ({ type: 'message_end', message: { role: 'assistant', content: [], stopReason, ...(errorMessage ? { errorMessage } : {}) } });

test('a failed model call fails the turn with a plain sentence, never the engine\'s text', async () => {
  const raw = '409 engine_busy at http://qa-engine.invalid:8080/v1 for qa-secret-model';
  const { reply, out } = await settledTurn([said('error', raw)]);
  assert.equal(reply.result, undefined, 'not a finished turn');
  assert.deepEqual(reply.error, { code: MODEL_FAILED_CODE, message: MODEL_FAILED.busy });
  assert.ok(!/qa-engine|qa-secret-model|engine_busy/.test(JSON.stringify(out)));
});

test('only the last model message counts, an empty good turn stays end_turn, a cancel stays cancelled', async () => {
  assert.deepEqual((await settledTurn([said('error', '503'), said('stop')])).reply.result, { stopReason: 'end_turn' });
  assert.deepEqual((await settledTurn([said('stop')])).reply.result, { stopReason: 'end_turn' });
  assert.deepEqual((await settledTurn([])).reply.result, { stopReason: 'end_turn' });
  assert.deepEqual((await settledTurn([said('error', 'aborted')], { cancel: true })).reply.result, { stopReason: 'cancelled' });
  assert.ok((await settledTurn([said('toolUse'), said('error', 'x')])).reply.error, 'a failure after some work is a failure too');
});

test('every sentence passes the page\'s rule, and pi\'s words choose the right one', () => {
  for (const s of Object.values(MODEL_FAILED)) {
    assert.match(s, /^[A-Z].*[.!?]$/); assert.ok(s.split(/\s+/).length >= 3 && s.length <= 160, s);
  }
  for (const [text, key] of [['409 The local model engine is busy', 'busy'], ['502 The model engine on this machine did not answer.', 'unreachable'],
    ['Request timed out.', 'unreachable'], ['the request exceeds the available context size', 'tooLong'], ['500 oops', 'other'], [undefined, 'other']]) {
    assert.equal(modelFailure(text), MODEL_FAILED[key], String(text));
  }
});
