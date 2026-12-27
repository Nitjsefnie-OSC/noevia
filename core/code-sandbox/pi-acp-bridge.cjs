'use strict';
// pi as an ACP agent, with its approvals routed to noevia.
//
// pi (github.com/earendil-works/pi) has no permission prompts by design and speaks its own JSONL
// RPC (`pi --mode rpc`), not ACP. Community `pi-acp` adapters bridge the protocol but do not
// document forwarding pi's extension dialogs, so with them noevia's gate could only fail closed.
// This bridge is small on purpose: it is an ACP agent on stdio (the supervisor spawns it like any
// harness), it runs one `pi --mode rpc` per session, and it translates:
//
//   ACP initialize / session/new / session/prompt / session/cancel  ->  pi prompt / abort
//   pi message_update text deltas                                    ->  agent_message_chunk
//   pi tool_execution_start / _end                                   ->  tool_call / tool_call_update
//   pi extension_ui_request "confirm" from noevia's gate             ->  session/request_permission
//
// The gate (server/code-harness-config.cjs, written into pi's agent dir by noevia) puts the real
// tool name and full input in the confirm message, so noevia classifies the actual command. Any
// other dialog, a malformed payload, a closed client or an unknown answer is a refusal: this
// bridge can only ever turn a question into "no" by itself, never into "yes".

const { spawn } = require('node:child_process');
const nodePath = require('node:path');

const PROTOCOL_VERSION = 1;
// Own names only (#1000): a tool named `toString`, `constructor` or `__proto__` is `other`, not
// whatever Object.prototype holds under that name.
const KIND = { bash: 'execute', write: 'edit', edit: 'edit', read: 'read', grep: 'search', find: 'search', ls: 'search' };
const DIALOGS = new Set(['confirm', 'select', 'input', 'editor']);
// The web gate (apps/web/server/code-service.cjs, APPROVAL_TIMEOUT_MS) times its own wait for a
// human out at 300000 ms and answers refused. Our own ask() to noevia needs the same deadline —
// otherwise a client that never answers (a dropped connection, a restarted server) leaves this
// bridge waiting forever and the whole turn hangs. Configurable so a deployment that changes the
// web timeout can keep the two in step.
const DEFAULT_ASK_TIMEOUT_MS = 300000;
// A pi child that spawns its own background children (or one that calls setsid) must still die
// with the session: killing its process group, not just the one pid, is what reaches those.
const KILL_GRACE_MS = 5000;
const RUST_FAILED = 'the sandbox bridge (rust) failed; closing the session';
// pi 0.87's bash tool (core/tools/bash.js) resolves only on exit 0 and otherwise throws its output
// with this status line appended last, so nothing the command printed can follow it.
const BASH_EXIT_LINE = /(?:^|\n)Command exited with code (\d{1,3})$/;
// What of a command's output goes back to noevia: its tail (the web side clips it again).
const MAX_COMMAND_OUTPUT = 8000;
// What a person reads when the model failed (noevia#4659). Never the engine's own words: they can name
// addresses and models. The page shows a sentence only with a capital, at least three words, an end mark
// and at most 160 characters; the test holds these to it.
const MODEL_FAILED = {
  busy: 'The model was busy with something else, so the task stopped. Try again in a moment.',
  unreachable: 'The model did not answer, so the task stopped. Try again in a moment.',
  tooLong: 'The task grew too long for this model, so it stopped. Try it in smaller steps.',
  other: 'The model could not finish its answer, so the task stopped. Try again in a moment.',
};
// The JSON-RPC code of that answer to `session/prompt`; noevia shows its message to the person.
const MODEL_FAILED_CODE = -32010;
// Calls noevia allowed that pi has not finished yet; bounded like `refusals`.
const MAX_ALLOWED_CALLS = 200;

/**
 * Pin pi's noninteractive surface as tightly as its v0.87 CLI permits. Discovered extensions can
 * execute before a tool call, so discovery is off and only noevia's managed gate is loaded.
 * Project resources are never trusted, sessions are not persisted, and the model sees only the
 * fixed tool set whose mutating members the gate intercepts.
 */
function piArgsFor(env = process.env) {
  const home = typeof env?.HOME === 'string' ? env.HOME : '';
  if (!nodePath.isAbsolute(home)) throw Error('The pi bridge needs the task private HOME.');
  return ['--mode', 'rpc', '--offline', '--no-session', '--no-approve', '--no-context-files', '--no-extensions',
    '--extension', nodePath.join(home, '.pi/agent/extensions/noevia-gate.js'),
    '--no-skills', '--no-prompt-templates', '--no-themes',
    '--tools', 'read,bash,edit,write,grep,find,ls'];
}

/**
 * Strict LF framing (pi's RPC rule): split on \n only, strip one trailing \r.
 *
 * A buffer that grows past `limit` used to be dropped silently and parsing carried on as if
 * nothing had happened — if the discarded data held a `response`/`agent_settled` event, whatever
 * was waiting on it (a `session/prompt` turn, a pending pi command) then waited forever. Now the
 * caller is told so it can fail the session instead of hanging it.
 */
function lines(onLine, onOverflow = () => {}, limit = 16 * 1024 * 1024) {
  let buffer = '';
  return (chunk) => {
    buffer += chunk;
    if (buffer.length > limit) { const size = buffer.length; buffer = ''; onOverflow(size); return; }
    let i;
    while ((i = buffer.indexOf('\n')) !== -1) {
      let line = buffer.slice(0, i); buffer = buffer.slice(i + 1);
      if (line.endsWith('\r')) line = line.slice(0, -1);
      if (!line.trim()) continue;
      let message; try { message = JSON.parse(line); } catch { continue; }
      onLine(message);
    }
  };
}

/**
 * The reason noevia gave for a refusal, as text for pi: the structured violation's own text when
 * the outcome carries one (`_meta.noevia`), else a JSON-RPC error's message. Bounded.
 */
function refusalReason(outcome, error) {
  const said = outcome && typeof outcome === 'object' ? outcome._meta?.noevia : null;
  const text = typeof said?.reason === 'string' && said.reason.trim() ? said.reason
    : typeof error?.message === 'string' && error.message.trim() ? error.message : '';
  return text ? text.slice(0, 4000) : '';
}

/**
 * A finished pi tool call as ACP `tool_call_update` (#3489). A bash call that noevia allowed ran,
 * so it also reports what noevia counts as a command run: its exit code (`rawOutput.exitCode`: 0
 * when pi returned normally, N from pi's own "Command exited with code N" line) and the tail of
 * its output. A call noevia did not allow never ran: no exit code and no output, whatever its
 * text says. Other tools report their status only, as before.
 */
function toolResultFor(event, ran) {
  const update = { sessionUpdate: 'tool_call_update', toolCallId: String(event?.toolCallId || ''), status: event?.isError ? 'failed' : 'completed' };
  if (event?.toolName !== 'bash' || !ran) return update;
  const blocks = Array.isArray(event.result?.content) ? event.result.content : [];
  let text = blocks.filter((b) => b && b.type === 'text' && typeof b.text === 'string').map((b) => b.text).join('\n');
  const matched = event.isError ? BASH_EXIT_LINE.exec(text.trimEnd()) : null;
  const exitCode = !event.isError ? 0 : matched ? Number(matched[1]) : null;
  if (exitCode !== null) update.rawOutput = { exitCode };
  if (text.length > MAX_COMMAND_OUTPUT) {
    text = text.slice(-MAX_COMMAND_OUTPUT);
    if (/^[\uDC00-\uDFFF]/.test(text)) text = text.slice(1); // never half a surrogate pair
  }
  if (text) update.content = [{ type: 'text', text }];
  return update;
}

/** Which of [`MODEL_FAILED`]'s sentences fits pi's error text. The text itself goes nowhere. */
function modelFailure(text) {
  const said = String(text ?? '');
  if (/context (?:length|size|window)|exceed_context|too long|too large|\b413\b/i.test(said)) return MODEL_FAILED.tooLong;
  if (/busy|\b(?:409|429)\b/i.test(said)) return MODEL_FAILED.busy;
  if (/did not answer|could not be reached|connection|fetch failed|socket|tim(?:ed? ?out)|\b50[234]\b/i.test(said)) return MODEL_FAILED.unreachable;
  return MODEL_FAILED.other;
}

function toolCallFor(payload) {
  const name = String(payload.toolName || '');
  const input = payload.input && typeof payload.input === 'object' ? payload.input : {};
  const path = typeof input.path === 'string' ? input.path : typeof input.file_path === 'string' ? input.file_path : null;
  // A read the gate saw leave the task's directory is not a read noevia may wave through: it goes
  // as `other` (asks), marked so no standing approval covers it (#113).
  const outside = payload.outsideWorkspace === true;
  return {
    toolCallId: String(payload.toolCallId || `pi-${name}`),
    title: name === 'bash' && typeof input.command === 'string' ? input.command : outside ? `${name} outside the workspace` : name,
    kind: !outside && Object.hasOwn(KIND, name) ? KIND[name] : 'other',
    rawInput: outside ? { ...input, noeviaOutsideWorkspace: true } : input,
    ...(path ? { locations: [{ path }] } : {}),
  };
}

/**
 * @param {{input: NodeJS.ReadableStream, output: NodeJS.WritableStream, piCommand?: string, piArgs?: string[],
 *          spawnFn?: typeof spawn, env?: object}} deps
 */
function createBridge({ input, output, piCommand = 'pi', piArgs = null, spawnFn = spawn, env = process.env,
  askTimeoutMs = Number(env?.PI_BRIDGE_ASK_TIMEOUT_MS) > 0 ? Number(env.PI_BRIDGE_ASK_TIMEOUT_MS) : DEFAULT_ASK_TIMEOUT_MS,
  onLog = () => {}, bridgeImpl = 'js' }) {
  // SANDBOX_BRIDGE_IMPL=rust (#999): framing and toolCallFor through sandbox-bridge.wasm. Its
  // module is loaded here, so a missing or mismatched one throws before anything is read. Any later
  // failure of it ends the session with one fixed message: refused, never allowed.
  const rust = bridgeImpl === 'rust' ? require('./sandbox-bridge-wasm.cjs') : null;
  if (rust) rust.ensure();
  const frame = rust ? (onLine, onOverflow) => rust.linesRust(onLine, onOverflow, undefined, () => failSession(RUST_FAILED)) : lines;
  const toolCallOf = rust ? (payload) => {
    try { return rust.toolCallForRust(payload); } catch (err) {
      if (err instanceof rust.SandboxBridgeError) failSession(RUST_FAILED);
      throw err; // as a JS TypeError here would: this call never becomes a permission
    }
  } : toolCallFor;
  let nextId = 1;
  const waiting = new Map(); // our requests to the ACP client, by id -> resolver function
  let pi = null, sessionId = null, turn = null, piSeq = 0, closed = false;
  let modelError = null; // the running turn's last model message failed: the sentence for the person
  const piPending = new Map();

  const send = (message) => { try { output.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n'); } catch { /* client gone */ } };
  const notify = (update) => send({ method: 'session/update', params: { sessionId, update } });
  // Why noevia refused a call, kept for the gate to fetch (see onUiRequest). Bounded; read once.
  const refusals = new Map(); // toolCallId -> reason text
  // The calls noevia allowed (the only ones that can have run), until pi reports their end.
  const allowed = new Set();
  const ask = (method, params, timeoutMs = askTimeoutMs, detailed = false) => new Promise((resolve) => {
    const id = `b${nextId++}`;
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      waiting.delete(id);
      // Time is up: the web gate itself will already have refused on its own clock, but our
      // wait must not depend on it ever answering. Resolving null here reads as "refused" to
      // every caller of ask(), and any reply that arrives after this under `id` is simply
      // unrecognised by onClientMessage and dropped (see there) — never applied late.
      resolve(detailed ? { result: null, error: null } : null);
    }, timeoutMs);
    timer.unref?.();
    waiting.set(id, (result, error = null) => {
      if (settled) return; settled = true; clearTimeout(timer);
      resolve(detailed ? { result: result ?? null, error } : result);
    });
    send({ id, method, params });
  });
  const toPi = (command) => { if (pi?.stdin.writable) pi.stdin.write(JSON.stringify(command) + '\n'); };
  const piCommandWithId = (command) => new Promise((resolve) => { const id = `p${++piSeq}`; piPending.set(id, resolve); toPi({ id, ...command }); });

  /**
   * Answer everything still waiting as a refusal: the running turn, every command pi never
   * acknowledged (#852: a `session/prompt` awaiting pi's ack would otherwise wait forever once pi
   * is gone), and every question to the client.
   */
  function refuseAllPending() {
    for (const resolve of piPending.values()) resolve({ type: 'response', success: false, error: 'pi is not running' });
    piPending.clear();
    if (turn) { const done = turn; turn = null; done({ stopReason: 'refusal' }); }
    for (const resolve of waiting.values()) resolve(null);
    waiting.clear();
  }

  /**
   * The session is over: refuse what is pending, stop pi, and let the bridge exit. Nothing can run
   * after this (pi is one per session), so the bridge stops reading the client and closes its
   * output; with pi's own handles gone too, the process ends and the supervisor hangs up, which is
   * what tells noevia the harness stopped even if it never reads a reply.
   */
  function endSession(reason, { error = false } = {}) {
    if (closed) return;
    closed = true;
    onLog(reason);
    if (error) send({ id: null, error: { code: -32000, message: reason } });
    refuseAllPending();
    killPi('SIGTERM');
    // Let whatever `done()`/resolve() just triggered (the `session/prompt` reply, in particular)
    // finish writing to `output` before it is closed — closing synchronously here would drop it.
    // Promise reactions are microtasks, so they have all run before this callback.
    setImmediate(() => {
      try { output.end?.(); } catch { /* gone */ }
      try { input.pause?.(); input.destroy?.(); } catch { /* gone */ }
    });
  }

  /** A protocol-level failure (an oversized line from either side): refuse cleanly rather than hang. */
  function failSession(reason) { endSession(reason, { error: true }); }

  /** Kill pi's whole process group, not just its own pid, falling back where that is unsupported. */
  function killPi(signal) {
    const dying = pi;
    if (!dying) return;
    const pid = dying.pid;
    const tryKill = (sig) => {
      try {
        if (typeof pid === 'number' && process.platform !== 'win32') process.kill(-pid, sig);
        else dying.kill(sig);
      } catch { try { dying.kill(sig); } catch { /* already gone */ } }
    };
    tryKill(signal);
    const timer = setTimeout(() => { if (pi === dying) tryKill('SIGKILL'); }, KILL_GRACE_MS);
    timer.unref?.();
  }

  async function onUiRequest(request) {
    if (!DIALOGS.has(request.method)) return; // notify/setStatus/…: fire and forget
    const refuse = () => toPi({ type: 'extension_ui_response', id: request.id, ...(request.method === 'confirm' ? { confirmed: false } : { cancelled: true }) });
    // The gate asking why its last call was refused: the words only, never a decision.
    if (request.method === 'input') {
      let asked; try { asked = JSON.parse(String(request.placeholder ?? '')); } catch { return refuse(); }
      if (!asked || asked.noevia !== 'refusal_reason') return refuse();
      const key = toolCallOf({ toolCallId: asked.toolCallId, toolName: asked.toolName }).toolCallId;
      const reason = refusals.get(key);
      refusals.delete(key);
      return reason ? toPi({ type: 'extension_ui_response', id: request.id, value: reason }) : refuse();
    }
    if (request.method !== 'confirm') return refuse();
    let payload; try { payload = JSON.parse(String(request.message ?? '')); } catch { return refuse(); }
    if (!payload || payload.noevia !== 'tool_call' || !payload.toolName) return refuse();
    const toolCall = toolCallOf(payload);
    const { result: answer, error } = await ask('session/request_permission', { sessionId, toolCall, options: [
      { optionId: 'allow_once', name: 'Allow once', kind: 'allow_once' },
      { optionId: 'reject_once', name: 'Decline', kind: 'reject_once' },
    ] }, askTimeoutMs, true).catch(() => ({ result: null, error: null }));
    const outcome = answer?.outcome;
    const confirmed = outcome?.outcome === 'selected' && outcome.optionId === 'allow_once';
    if (confirmed) {
      if (allowed.size >= MAX_ALLOWED_CALLS) allowed.delete(allowed.values().next().value);
      allowed.add(toolCall.toolCallId);
    } else {
      // noevia's own words for the refusal (#704: a malformed call's correction), so pi's model
      // can fix the call instead of reading a bare "declined".
      const reason = refusalReason(outcome, error);
      if (reason) {
        if (refusals.size >= 50) refusals.delete(refusals.keys().next().value);
        refusals.set(toolCall.toolCallId, reason);
      }
    }
    toPi({ type: 'extension_ui_response', id: request.id, confirmed });
  }

  function onPiEvent(event) {
    if (event.type === 'response' && event.id && piPending.has(event.id)) { piPending.get(event.id)(event); piPending.delete(event.id); return; }
    if (event.type === 'extension_ui_request') { void onUiRequest(event); return; }
    if (event.type === 'message_update' && event.assistantMessageEvent?.type === 'text_delta') {
      notify({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: String(event.assistantMessageEvent.delta ?? '') } });
    } else if (event.type === 'message_update' && event.assistantMessageEvent?.type === 'thinking_delta') {
      notify({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: String(event.assistantMessageEvent.delta ?? '') } });
    } else if (event.type === 'tool_execution_start') {
      notify({ sessionUpdate: 'tool_call', ...toolCallOf({ toolCallId: event.toolCallId, toolName: event.toolName, input: event.args }), status: 'in_progress' });
    } else if (event.type === 'tool_execution_end') {
      const ran = allowed.delete(toolCallOf({ toolCallId: event.toolCallId, toolName: event.toolName }).toolCallId);
      notify(toolResultFor(event, ran));
    } else if (event.type === 'message_end' && event.message?.role === 'assistant') {
      // pi keeps a failed model call as a message (`stopReason: 'error'`) and settles as usual. A later
      // message that worked (pi's own retry, a compaction) takes it back.
      modelError = event.message.stopReason === 'error' ? modelFailure(event.message.errorMessage) : null;
    } else if (event.type === 'agent_settled' && turn) {
      // `agent_end` finishes only one low-level run; retry, compaction or continuation may
      // follow. `agent_settled` is pi 0.87's promise that the whole user turn is actually done.
      const done = turn; turn = null;
      if (modelError && !done.cancelled) { onLog(`the model failed: ${modelError}`); done(Promise.reject(Object.assign(Error(modelError), { code: MODEL_FAILED_CODE }))); return; }
      done({ stopReason: done.cancelled ? 'cancelled' : 'end_turn' });
    }
  }

  function startPi(cwd) {
    // `detached: true` gives pi its own process group (on the platforms that have one) so that
    // anything it spawns — including a child that calls setsid to dodge a plain SIGTERM — dies
    // with it, instead of surviving until a supervisor-level group kill, or escaping that too.
    pi = spawnFn(piCommand, piArgs || piArgsFor(env), { cwd, env, stdio: ['pipe', 'pipe', 'pipe'], detached: true });
    pi.stdout.setEncoding('utf8');
    pi.stdout.on('data', frame(
      (event) => { if (!closed) onPiEvent(event); },
      (size) => failSession(`pi's output exceeded the ${size}-byte line buffer; closing the session`),
    ));
    pi.stderr?.resume?.();
    // Writing to a pi that has just died is EPIPE on its stdin; 'exit'/'error' below handle that.
    pi.stdin.on?.('error', () => {});
    // pi gone (it crashed at startup, was killed, or could not be spawned) ends the session: every
    // pending command and the turn are refused, never left waiting on an ack that cannot come.
    const gone = (child, why) => { if (pi === child) pi = null; endSession(why); };
    const child = pi;
    pi.on('exit', (code, signal) => gone(child, `pi exited (${signal || code})`));
    pi.on('error', (err) => gone(child, `pi failed: ${String(err?.message || err)}`));
  }

  const methods = {
    initialize: async () => ({ protocolVersion: PROTOCOL_VERSION, agentCapabilities: { loadSession: false },
      agentInfo: { name: 'pi (noevia bridge)', version: '1' }, authMethods: [] }),
    'session/new': async (params) => {
      if (sessionId) throw Object.assign(Error('One session per bridge'), { code: -32602 });
      startPi(typeof params?.cwd === 'string' ? params.cwd : undefined);
      sessionId = 'pi-1';
      return { sessionId };
    },
    'session/prompt': async (params) => {
      if (!pi || params?.sessionId !== sessionId) throw Object.assign(Error('No such session'), { code: -32602 });
      if (turn) throw Object.assign(Error('A prompt is already running'), { code: -32602 });
      const text = (Array.isArray(params.prompt) ? params.prompt : []).filter((b) => b?.type === 'text').map((b) => b.text).join('\n');
      modelError = null;
      const finished = new Promise((resolve) => { turn = resolve; });
      finished.catch(() => {}); // read below, after pi's ack; a failure before that must not end the bridge
      const accepted = await piCommandWithId({ type: 'prompt', message: text });
      if (accepted && accepted.success === false) { turn = null; return { stopReason: 'refusal' }; }
      return finished;
    },
  };

  function onClientMessage(message) {
    if (message.id !== undefined && message.method === undefined) {
      // A reply for an id we are no longer waiting on (already timed out, already answered) is
      // simply unrecognised here and dropped — never applied as a late decision.
      const resolve = waiting.get(message.id); waiting.delete(message.id);
      resolve?.(message.error ? null : message.result, message.error || null);
      return;
    }
    if (message.method === 'session/cancel') { if (turn) turn.cancelled = true; toPi({ type: 'abort' }); return; }
    const handler = methods[message.method];
    if (!handler) { if (message.id !== undefined) send({ id: message.id, error: { code: -32601, message: 'Method not found' } }); return; }
    handler(message.params).then((result) => send({ id: message.id, result }),
      (error) => send({ id: message.id, error: { code: error.code || -32603, message: String(error.message) } }));
  }

  input.setEncoding?.('utf8');
  input.on('data', frame(
    (message) => { if (!closed) onClientMessage(message); },
    (size) => failSession(`the client's message exceeded the ${size}-byte line buffer; closing the session`),
  ));
  // The client closing is the end of the task: refuse whatever is still waiting and stop pi
  // (its whole process group, so nothing it spawned survives the session).
  input.on('end', () => {
    for (const resolve of waiting.values()) resolve(null);
    waiting.clear();
    killPi('SIGTERM');
  });
  return { get pi() { return pi; } };
}

module.exports = { createBridge, toolCallFor, toolResultFor, lines, piArgsFor, refusalReason, modelFailure, MODEL_FAILED, MODEL_FAILED_CODE };

if (require.main === module) {
  // stderr is what the supervisor logs ("agent: …"): why a session ended is worth a line there.
  const onLog = (line) => { try { process.stderr.write(`pi-acp-bridge: ${String(line).slice(0, 2000)}\n`); } catch { /* gone */ } };
  const options = { input: process.stdin, output: process.stdout, piCommand: process.env.PI_COMMAND || 'pi', onLog };
  if (process.env.SANDBOX_BRIDGE_IMPL !== undefined) {
    // Set by the supervisor (#999); pi never sees it.
    const { SANDBOX_BRIDGE_IMPL: flag, ...env } = process.env;
    options.env = env;
    options.bridgeImpl = require('./sandbox-bridge-wasm.cjs').resolveImpl(flag, onLog);
  }
  try {
    createBridge(options);
  } catch {
    const message = options.bridgeImpl === 'rust' ? RUST_FAILED : 'the bridge could not start; closing the session';
    onLog(message);
    try { process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: null, error: { code: -32000, message } }) + '\n'); } catch { /* gone */ }
    process.exitCode = 1;
  }
}
