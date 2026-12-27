'use strict';
// ── The account's own subscriptions in chats (sign-in slice 3c) ─────────────
// A chat whose provider is the `claude-cli`, `codex-cli` or `gemini-cli` row runs its turn in the person's own signed-in
// Claude Code, Codex or Antigravity, through the Rust front's CLI runner (cli_provider_routes.rs `internal_turn`, POST /v1/cli/turn on the internal store listener:
// 127.0.0.1:NOEVIA_PROJECT_STORE_PORT, header x-noevia-store-token). The rows are never stored: the Rust provider
// listing adds one for an account signed in to that subscription while cliSignIn and cliTurns are on, and getProvider
// (providers.cjs) answers it by id.
//
// fetchFor(ownerId, {providerId}) returns a fetch-shaped function that takes the /chat/completions body the chat loop builds and
// answers in /chat/completions shape (streamed SSE chunks or one JSON completion), as chatgpt-oauth.cjs does.
// Only the last message the person typed is sent: no system prompt, memory, earlier messages, tool definitions or
// Diary text reach the CLI from here (earlier questions and answers are the front's to add, sign_in_history.rs). The caller's abort signal reaches the Rust front, which
// cancels the turn in the runner. Owner-started only: chat.cjs calls this for the signed-in person's own chat.

const { readCappedJson } = require('./http.cjs');

const PROVIDER_ID = 'claude-cli';
const CODEX_PROVIDER_ID = 'codex-cli';
const GEMINI_PROVIDER_ID = 'gemini-cli';
// Each row's id is also its kind. `cli` is the runner's name for the program; `app` and `name` are what people read.
const ROWS = {
  [PROVIDER_ID]: { cli: 'claude', label: 'Claude (your subscription)', name: 'Claude', app: 'Claude Code', subscription: 'Claude subscription' },
  [CODEX_PROVIDER_ID]: { cli: 'codex', label: 'ChatGPT via Codex (your subscription)', name: 'ChatGPT', app: 'Codex', subscription: 'ChatGPT subscription' },
  // The runner's name for Google's Antigravity CLI is `agy`.
  [GEMINI_PROVIDER_ID]: { cli: 'agy', label: 'Gemini (your subscription)', name: 'Gemini', app: 'Antigravity', subscription: 'Gemini subscription' },
};
const rowFor = (id) => (typeof id === 'string' && Object.hasOwn(ROWS, id) ? ROWS[id] : null);
// Never resolvable (RFC 2606 `.invalid`): if any path ever used a row with a plain fetch, nothing would leave.
const baseUrlFor = (id) => `http://${id}.invalid/v1`;
const BASE_URL = baseUrlFor(PROVIDER_ID);

/** The reserved id of the row a provider is, or null. */
const cliTurnId = (provider) => (!provider ? null : rowFor(provider.kind) ? provider.kind : rowFor(provider.id) ? provider.id : null);
const isCliTurnProvider = (provider) => cliTurnId(provider) !== null;
/** "Claude subscription" or "ChatGPT subscription", for the messages chat.cjs writes. */
const subscriptionName = (provider) => (rowFor(cliTurnId(provider)) || ROWS[PROVIDER_ID]).subscription;

/** The row getProvider answers for a reserved id (null for any other, including none): external, private, no key, no reachable endpoint. */
function providerRow(id) {
  const row = rowFor(id);
  if (!row) return null;
  return { id, kind: id, label: row.label, baseUrl: baseUrlFor(id), apiKey: '', defaultModel: '', shared: false, external: true };
}

let configured = null;
function configure(opts) {
  configured = opts ? { port: Number(opts.port), token: String(opts.token || '') } : null;
}

function errorResponse(status, message) {
  return new Response(JSON.stringify({ error: { message } }), { status, headers: { 'content-type': 'application/json', 'x-noevia-provider-message': '1' } });
}

const refusals = ({ name, app }) => ({
  400: `${name} could not take this message.`,
  401: `${name} turns are not set up on this server.`,
  404: `${name} turns are turned off on this server. Choose another provider in the model popup.`,
  409: `${app} is not installed on this server.`,
  429: `${name} is busy with another turn. Try again in a moment.`,
  503: `${name} cannot be reached from this server right now.`,
});

/** What the person reads for the runner's error events; any other kind reads as `failed`, never as it came. */
const STOPPED = {
  usage_limit: ({ name }) => `${name} has reached your plan's usage limit. Try again later.`,
  // The provider answered "too many requests" (429): the plan's limit is one reason, not the only one, so it is not said as a fact.
  turned_down: ({ name }) => `${name} turned this message down for now. That can be your plan's limit. Try again later, or pick another model.`,
  not_signed_in: ({ name }) => `${name} is signed out. Sign in again in Settings → Providers.`,
  no_answer: ({ name }) => `${name} did not start to answer, so this was stopped. Send the message again, or pick another model.`,
  // The program gives no reason that may be shown: only what is certain.
  failed: ({ name }) => `${name} could not answer. Try again in a moment, or pick another model.`,
};

/** The kind a person reads. Gemini's program never says that a limit is reached: the runner calls every 429 of Google's that. */
const shownKind = (kind, row) => (kind === 'usage_limit' && row === ROWS[GEMINI_PROVIDER_ID] ? 'turned_down' : kind);
/** The kinds the page has words for in every language: the code its error event carries, beside the sentence above. */
const PAGE_CODES = { usage_limit: 'sign_in_limit', turned_down: 'sign_in_turned_down' };
/** What the error event of a failed turn adds for the page: { code, account }, or nothing. */
const failureCode = (error) => (error?.source === 'account' && Object.values(PAGE_CODES).includes(error.code) && Object.values(ROWS).some((r) => r.name === error.account)
  ? { code: error.code, account: error.account } : {});

/** Every cause of a failed turn the log may name. Only these words are ever written: whatever else arrives reads "unknown". */
const LOGGED = new Set([
  'failed', 'usage_limit', 'turned_down', 'not_signed_in', 'no_answer', // the runner's error events
  'too_long', 'interrupted', 'no_end', 'connection_lost', 'unreachable', 'not_configured', 'refused', // the way there
  'provider_disabled', 'chat_model_unavailable', 'diary_chat', 'chat_unchecked', // the front's codes
]);
/** One line about a failed turn: the row, the cause and the HTTP status. Never the program's text, the prompt, the account or a key. */
function logFailure(providerId, kind, status) {
  console.warn(`[cli-turn] failed provider=${rowFor(providerId) ? providerId : 'unknown'} kind=${LOGGED.has(kind) ? kind : 'unknown'} status=${Number.isInteger(status) ? status : 0}`);
}

/** The data payloads of an SSE byte stream, one JSON value each (comments and blank lines skipped). */
async function* sseData(body) {
  const decoder = new TextDecoder();
  let buf = '';
  for await (const chunk of body) {
    buf += decoder.decode(chunk, { stream: true });
    let cut;
    while ((cut = buf.indexOf('\n\n')) !== -1) {
      const frame = buf.slice(0, cut);
      buf = buf.slice(cut + 2);
      for (const line of frame.split('\n')) {
        if (!line.startsWith('data: ')) continue;
        try { yield JSON.parse(line.slice(6)); } catch { /* not ours: skipped */ }
      }
    }
  }
}

/** Who answers a turn on a subscription row, for the page: the account and, once its program has said so, the model it runs. */
function answeredBy(provider, model = null, earlier = null) {
  const id = cliTurnId(provider);
  return id ? { kind: 'account', label: ROWS[id].name, provider: id, ...(model ? { model } : {}), ...(earlier ? { earlier } : {}) } : null;
}
/** What of the chat went along, in the front's own numbers (header x-noevia-earlier), or null when it said nothing readable. */
function earlierOf(header) {
  let v = null;
  try { v = JSON.parse(String(header || '')); } catch { return null; }
  const n = (x) => Number.isSafeInteger(x) && x >= 0;
  if (!v || !['ok', 'alone'].includes(v.state) || ![v.sent, v.total, v.tooOld, v.unproven].every(n)) return null;
  // An account this server has no name for is said as `other`, never left out.
  const from = Array.isArray(v.from) ? [...new Set(v.from.map((c) => Object.values(ROWS).find((r) => r.cli === c)?.name ?? 'other'))] : [];
  return { state: v.state, sent: v.sent, total: v.total, tooOld: v.tooOld, unproven: v.unproven, from };
}
/** A model's name as the program gave it, when it is one a page can show; anything else is not known. */
const reportedModel = (v) => (typeof v === 'string' && /^[A-Za-z0-9][\x20-\x7e]{0,79}$/.test(v.trim()) ? v.trim() : null);

/** The relayed turn as /chat/completions events: {content}, {finish, usage}, {error}. The model the program says it runs goes to `onModel`, why the turn failed to `onFail`. */
async function* turnParts(body, row, onModel, onFail) {
  for await (const f of sseData(body)) {
    if (f.t === 'end') {
      if (f.error) onFail(f.error);
      if (f.error === 'too_long') yield { error: `${row.name} ran too long and was stopped.` };
      else if (f.error) yield { error: `The ${row.name} turn was interrupted.` };
      return;
    }
    if (f.t !== 'turn' || !f.ev || typeof f.ev !== 'object') continue;
    const ev = f.ev;
    if (ev.type === 'init') { const model = reportedModel(ev.model); if (model) onModel?.(model); }
    else if (ev.type === 'text' && typeof ev.text === 'string') yield { content: ev.text };
    else if (ev.type === 'result') {
      const u = ev.usage && typeof ev.usage === 'object' ? ev.usage : {};
      // The runner reports {input, output} for both programs.
      yield { finish: 'stop', usage: { prompt_tokens: Number(u.input ?? u.input_tokens) || 0, completion_tokens: Number(u.output ?? u.output_tokens) || 0 } };
    } else if (ev.type === 'error') {
      const kind = String(ev.kind || 'error').slice(0, 80);
      onFail(kind);
      const shown = shownKind(kind, row);
      yield { error: (Object.hasOwn(STOPPED, shown) ? STOPPED[shown] : STOPPED.failed)(row), ...(Object.hasOwn(PAGE_CODES, shown) ? { code: PAGE_CODES[shown] } : {}) };
    }
  }
  // The front's stream ended with no end frame (it restarted, or the connection dropped): an error, never a silent end.
  onFail('no_end');
  yield { error: `The ${row.name} turn was interrupted.` };
}

function chunk(id, model, delta, finish, usage) {
  const c = { id, object: 'chat.completion.chunk', created: Math.floor(Date.now() / 1000), model, choices: [{ index: 0, delta, finish_reason: finish || null }] };
  if (usage) c.usage = usage;
  return `data: ${JSON.stringify(c)}\n\n`;
}

/**
 * The fetch chat.cjs uses for a turn on the Claude subscription row. `prompt` is exactly what the person typed, bound
 * by chat.cjs before it builds anything (T2 #3997 H2): the request body chat.cjs sends here (system prompt, memory,
 * history, attached files, tool notes, a summary request) is never read for the prompt. `cookie` is the browser's own
 * session cookie, which the front checks again (owner-started only, H1). One turn per chat request: a second call
 * (a retry, a tool round, a summary) is refused, so it can never start another turn.
 * `model` is the model the chat picked; the row's own id, or none, is the program's own default and is not sent. The
 * front refuses a model the account does not have (409 chat_model_unavailable).
 * `chatId` is the chat the message belongs to: the front looks there itself for any use of the Diary and refuses (409
 * diary_chat). It is never passed on to the program.
 * `onEarlier` hears in numbers which earlier messages the front sent along (its switch `signInHistory`), before the model.
 * `onModel` hears the model the program itself says it runs ("opus" may answer as claude-opus-5-5), before any text.
 */
function fetchFor(ownerId, { providerId = PROVIDER_ID, model: picked = null, chatId = null, prompt, cookie = '', onModel = null, onEarlier = null, env = process.env, fetchImpl = fetch } = {}) {
  const row = rowFor(providerId);
  if (!row) throw new Error('not a subscription row');
  const REFUSALS = refusals(row);
  let used = false;
  return async function cliTurnFetch(url, init = {}) {
    let pathname = '';
    try { pathname = new URL(String(url)).pathname; } catch { /* checked below */ }
    if (!/\/chat\/completions$/.test(pathname)) return errorResponse(404, `Only chats are available through your ${row.subscription}.`);
    let body;
    try { body = JSON.parse(String(init.body || '')); } catch { return errorResponse(400, 'The chat request was not valid JSON.'); }
    if (!body || typeof body !== 'object') return errorResponse(400, 'The chat request was not valid JSON.');
    if (typeof prompt !== 'string' || !prompt.trim()) return errorResponse(400, `Type a message for ${row.name}.`);
    if (used) return errorResponse(409, `This message already went to ${row.name}. Send a new message to ask again.`);
    const useConfigured = env === process.env && configured;
    const port = useConfigured ? configured.port : Number(env.NOEVIA_PROJECT_STORE_PORT);
    const token = useConfigured ? configured.token : String(env.NOEVIA_PROJECT_STORE_TOKEN || '');
    if (!ownerId || !Number.isInteger(port) || port < 1 || port > 65535 || token.length < 32) { logFailure(providerId, 'not_configured', 503); return errorResponse(503, REFUSALS[503]); }
    used = true;
    let r;
    try {
      r = await fetchImpl(`http://127.0.0.1:${port}/v1/cli/turn`, {
        method: 'POST', redirect: 'error', signal: init.signal,
        headers: { 'content-type': 'application/json', 'x-noevia-store-token': token, ...(typeof cookie === 'string' && cookie ? { cookie } : {}) },
        // The front takes "claude" when no program is named, so only the others name one.
        body: JSON.stringify({ userId: String(ownerId), prompt, ...(row.cli === 'claude' ? {} : { cli: row.cli }), ...(typeof picked === 'string' && picked && picked !== providerId ? { model: picked } : {}), ...(typeof chatId === 'string' && chatId ? { chatId } : {}) }),
      });
    } catch (e) {
      if (init.signal?.aborted) throw e;
      logFailure(providerId, 'unreachable', 503);
      return errorResponse(503, REFUSALS[503]);
    }
    if (!r.ok || !r.body) {
      // A 409 is "not installed" unless the front says the account switched this sign-in off (Settings > Providers), or
      // that it does not have the picked model or is signed out.
      let code = '';
      if (r.status === 409) {
        try { code = String((await readCappedJson(r, 16 * 1024))?.code || ''); } catch { /* an empty, oversized, or odd body is the old 409 */ }
      }
      logFailure(providerId, code || 'refused', r.status);
      if (r.status === 409) {
        if (code === 'provider_disabled') return errorResponse(409, `${row.name} is turned off in Settings. Turn it on in Settings > Providers, or choose another provider in the model popup.`);
        if (code === 'chat_unchecked') return errorResponse(409, require('./chat-model-choice.cjs').PICK_UNCHECKED_CHAT_TEXT);
        if (code === 'diary_chat') return errorResponse(409, require('./chat-model-choice.cjs').PICK_DIARY_CHAT_TEXT);
        if (code === 'not_signed_in') return errorResponse(409, STOPPED.not_signed_in(row));
        if (code === 'chat_model_unavailable') return errorResponse(409, `${row.name} does not offer the model picked for this chat. Nothing was sent. Pick another model.`);
      }
      return errorResponse(r.status >= 400 ? r.status : 502, REFUSALS[r.status] || `${row.name} did not answer.`);
    }
    const model = typeof body.model === 'string' && body.model ? body.model.slice(0, 80) : providerId;
    const id = `chatcmpl-cli-${Date.now().toString(36)}`;
    const earlier = earlierOf(r.headers.get('x-noevia-earlier'));
    if (earlier) onEarlier?.(earlier);
    // The first cause only: one line a turn. A turn the person stopped did not fail.
    let failed = false;
    const onFail = (kind) => { if (!failed && !init.signal?.aborted) logFailure(providerId, kind, r.status); failed = true; };
    const parts = turnParts(r.body, row, onModel, onFail);
    if (body.stream === true) {
      const enc = new TextEncoder();
      const stream = new ReadableStream({
        async pull(controller) {
          try {
            const { value, done } = await parts.next();
            if (done) { controller.enqueue(enc.encode('data: [DONE]\n\n')); controller.close(); return; }
            if (value.error) controller.enqueue(enc.encode(`data: ${JSON.stringify({ error: { message: value.error, source: 'account', ...(value.code ? { code: value.code, account: row.name } : {}) } })}\n\n`));
            else if (value.finish) controller.enqueue(enc.encode(chunk(id, model, {}, value.finish, value.usage)));
            else controller.enqueue(enc.encode(chunk(id, model, { role: 'assistant', content: value.content })));
          } catch (e) { onFail('connection_lost'); controller.error(e); }
        },
        cancel() { parts.return?.(); },
      });
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    let text = '';
    let usage;
    try {
      for await (const p of parts) {
        if (p.error) return errorResponse(502, p.error);
        if (p.content) text += p.content;
        if (p.usage) usage = p.usage;
      }
    } catch (e) { onFail('connection_lost'); throw e; }
    const completion = { id, object: 'chat.completion', created: Math.floor(Date.now() / 1000), model, choices: [{ index: 0, message: { role: 'assistant', content: text }, finish_reason: 'stop' }] };
    if (usage) completion.usage = usage;
    return new Response(JSON.stringify(completion), { status: 200, headers: { 'content-type': 'application/json' } });
  };
}

module.exports = { PROVIDER_ID, CODEX_PROVIDER_ID, GEMINI_PROVIDER_ID, BASE_URL, configure, cliTurnId, isCliTurnProvider, subscriptionName, answeredBy, failureCode, providerRow, fetchFor };
