'use strict';

const fs = require('node:fs');
const http = require('node:http');
const https = require('node:https');
const { parseArgs } = require('node:util');
const { repairToolArguments } = require('./lib/repair.cjs');

const LOOPBACK = '127.0.0.1';
const CHAT = '/v1/chat/completions';
const QUEUE_PATHS = new Set(['/activity', '/api/inference/queue', '/gate/v1/status']);
const MAX_BODY = 16 * 1024 * 1024;
// The model gate consumes model to check the held ID, then filters against ALLOWED_FIELDS.
const GATE_FIELDS = ('model messages tools tool_choice parallel_tool_calls temperature top_p top_k min_p ' +
  'max_tokens max_completion_tokens stream stop response_format presence_penalty frequency_penalty ' +
  'repeat_penalty repetition_penalty seed reasoning_effort reasoning_format chat_template_kwargs ' +
  'thinking_budget_tokens').split(' ');

function readTokenFile(tokenFile) {
  const st = fs.statSync(tokenFile);
  if (!st.isFile()) throw new Error('token file must be a regular file');
  if (process.platform !== 'win32' && (st.mode & 0o077) !== 0) {
    throw new Error('token file must have mode 0600 or stricter');
  }
  const token = fs.readFileSync(tokenFile, 'utf8').trim();
  if (!token || /[\r\n]/.test(token)) throw new Error('token file must contain a single-line token');
  return token;
}

function adaptQueue(rawBody) {
  let q;
  try {
    q = JSON.parse(rawBody);
  } catch {
    return { others_active: true, seconds_since: 0, queue: null };
  }
  if (!q || typeof q !== 'object' || Array.isArray(q)) {
    return { others_active: true, seconds_since: 0, queue: null };
  }
  if (typeof q.scheduler === 'object' && q.scheduler !== null && !Array.isArray(q.scheduler)) {
    const sched = q.scheduler;
    const inFlight = sched.in_flight && typeof sched.in_flight === 'object' && !Array.isArray(sched.in_flight)
      ? Object.values(sched.in_flight).reduce((a, b) => a + (Number(b) || 0), 0)
      : 0;
    const waiting = Array.isArray(sched.queue) ? sched.queue.length : 0;
    const swapping = sched.switch !== undefined && sched.switch !== 'idle';
    const leases = Number(sched.leases) || 0;
    const sessionHolds = Number(sched.session_holds) || 0;
    const ownerHold = sched.owner_hold === true || (Number(sched.owner_hold_remaining_ms) || 0) > 0;
    const maintHeld = q.maintenance?.held === true;
    const routerDown = sched.router_up === false;
    const othersActive = inFlight > 0 || waiting > 0 || swapping || leases > 0 || sessionHolds > 0 || ownerHold || maintHeld || routerDown;
    return {
      others_active: othersActive,
      seconds_since: othersActive ? 0 : null,
      queue: {
        running: inFlight,
        waiting,
        userWaiting: waiting + leases + sessionHolds + (ownerHold ? 1 : 0),
        swapping,
        ownerHold,
      },
    };
  }
  if (typeof q.waiting !== 'number' || !Number.isFinite(q.waiting) ||
      typeof q.running !== 'number' || !Number.isFinite(q.running) ||
      (typeof q.swapping !== 'boolean' && (typeof q.swapping !== 'number' || !Number.isFinite(q.swapping)))) {
    return { others_active: true, seconds_since: 0, queue: null };
  }
  const userWaiting = Number(q.userWaiting) || 0;
  const swapping = Number(q.swapping) || 0;
  const running = Number(q.running) || 0;
  const ownerHold = q.ownerHold === true || q.owner_hold === true ||
    (Number(q.ownerHoldRemainingS) || 0) > 0 || (Number(q.owner_hold_remaining_ms) || 0) > 0;
  const othersActive = userWaiting > 0 || swapping > 0 || ownerHold;
  return {
    others_active: othersActive,
    seconds_since: othersActive || running > 0 ? 0 : null,
    queue: q,
  };
}

async function readBody(stream) {
  const chunks = [];
  let size = 0;
  for await (const chunk of stream.iterator({ destroyOnReturn: false })) {
    size += chunk.length;
    if (size > MAX_BODY) throw new RangeError('body too large');
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

function upstreamRequest(target, method, path, body, signal, extraHeaders = {}) {
  return new Promise((resolve, reject) => {
    const headers = {
      ...extraHeaders,
      ...(body ? { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) } : {}),
    };
    const { protocol, ...opts } = target;
    const mod = protocol === 'https:' ? https : http;
    const request = mod.request({ ...opts, method, path, headers, signal, agent: false }, async response => {
      try {
        resolve({ status: response.statusCode, headers: response.headers, body: await readBody(response) });
      } catch (error) {
        response.destroy();
        reject(error);
      }
    });
    request.on('error', reject);
    request.end(body);
  });
}

function send(res, status, headers, body) {
  const forwarded = { ...headers, connection: 'close' };
  delete forwarded['transfer-encoding'];
  res.writeHead(status, forwarded).end(body);
}

function repairAnswer(answer) {
  for (const { message } of answer.choices) {
    if (message.tool_calls === undefined) continue;
    if (!Array.isArray(message.tool_calls)) return 'tool calls must be an array';
    for (const tool of message.tool_calls) {
      const text = tool?.function?.arguments;
      if (typeof text === 'string' && text.trimStart().startsWith('{')) {
        try {
          JSON.parse(text);
          continue;
        } catch { /* only invalid JSON is eligible for repair */ }
      }
      const parsed = repairToolArguments(text);
      if (!parsed.ok) return parsed.error;
      tool.function.arguments = parsed.text;
    }
  }
  return null;
}

function replay(answer) {
  const { id, model, created, system_fingerprint, choices, usage } = answer;
  const base = { id, model, created, system_fingerprint, object: 'chat.completion.chunk' };
  const frame = fields => 'data: ' + JSON.stringify({ ...base, ...fields }) + '\n\n';
  const deltas = choices.map(({ index, message }) => {
    const { role = 'assistant', content, tool_calls } = message;
    const calls = tool_calls?.map((call, index) => ({ ...call, index }));
    return { index, delta: { role, content, tool_calls: calls }, finish_reason: null };
  });
  return frame({ choices: deltas }) +
    frame({ choices: choices.map(({ index, finish_reason }) => ({ index, delta: {}, finish_reason })) }) +
    (usage ? frame({ choices: [], usage }) : '') + 'data: [DONE]\n\n';
}

function createShim({
  upstream,
  cap = 2048,
  tokenFile,
  queuePath = '/activity',
  queueUpstream,
  seed,
  log = console.log,
  reserveCorrection,
  reserveCompletion,
  onChatResponse,
} = {}) {
  if (!Number.isInteger(cap) || cap < 1 || cap > 2048) throw new Error('cap must be between 1 and 2048');
  if (!QUEUE_PATHS.has(queuePath)) throw new Error('queuePath must be /activity, /api/inference/queue, or /gate/v1/status');
  const url = upstream?.startsWith('/') ? null : new URL(upstream);
  if (url && (!['http:', 'https:'].includes(url.protocol) || url.username || url.password ||
      url.pathname !== '/' || url.search || url.hash)) {
    throw new Error('upstream must be an HTTP(S) origin or an absolute socket path');
  }
  const target = url ? { protocol: url.protocol, hostname: url.hostname, port: url.port || undefined }
    : { socketPath: upstream };
  const authHeaders = tokenFile ? { authorization: 'Bearer ' + readTokenFile(tokenFile) } : {};

  const qUrl = queueUpstream ? new URL(queueUpstream) : null;
  const queueTarget = qUrl
    ? { protocol: qUrl.protocol, hostname: qUrl.hostname, port: qUrl.port || (qUrl.protocol === 'https:' ? 443 : 80) }
    : target;
  const queueAuthHeaders = queueUpstream ? {} : authHeaders;
  async function fetchActivity(signal) {
    const result = await upstreamRequest(queueTarget, 'GET', queuePath, undefined, signal, queueAuthHeaders);
    if ((queuePath === '/api/inference/queue' || queuePath === '/gate/v1/status') && result.status === 200) {
      const adapted = JSON.stringify(adaptQueue(result.body));
      return { status: 200, headers: { 'content-type': 'application/json' }, body: Buffer.from(adapted) };
    }
    return result;
  }

  let chatting = false;
  const server = http.createServer({ requestTimeout: 30_000, headersTimeout: 10_000 }, async (req, res) => {
    let retries = 0, usage, ownsChat = false;
    const controller = new AbortController();
    const deadline = setTimeout(() => controller.abort(), 420_000);
    res.once('close', () => controller.abort());
    const reply = (status, headers, body) => {
      if (req.method === 'POST' && req.url === CHAT) {
        const receipt = { 'x-local-builder-retries': String(retries), 'x-local-builder-completions': '1' };
        onChatResponse?.(receipt);
        headers = { ...headers, ...receipt };
      }
      send(res, status, headers, body);
    };
    const fail = (status, message) => reply(status, { 'content-type': 'application/json' },
      JSON.stringify({ error: { message } }));
    try {
      const host = server.address()?.port;
      if (req.headers.host !== LOOPBACK + ':' + host) return fail(403, 'loopback host required');
      const path = req.url.split('?')[0];
      if (req.method === 'GET' && path === '/v1/models') {
        const result = await upstreamRequest(target, 'GET', req.url, undefined, controller.signal, authHeaders);
        return reply(result.status, result.headers, result.body);
      }
      if (req.method === 'GET' && path === '/activity') {
        const result = await fetchActivity(controller.signal);
        return reply(result.status, result.headers, result.body);
      }
      if (req.method !== 'POST' || req.url !== CHAT) return fail(404, 'unknown route');
      if (chatting) return fail(429, 'one chat request at a time');
      chatting = ownsChat = true;
      let input;
      try {
        input = JSON.parse(await readBody(req));
      } catch (error) {
        return fail(error instanceof RangeError ? 413 : 400, 'invalid request body');
      }
      if (!Array.isArray(input?.messages)) return fail(400, 'messages must be an array');
      if (reserveCompletion && !await reserveCompletion()) return fail(429, 'completion budget exhausted');
      const body = Object.fromEntries(GATE_FIELDS.filter(key => Object.hasOwn(input, key)).map(key => [key, input[key]]));
      body.stream = false;
      for (const key of ['max_tokens', 'max_completion_tokens']) {
        if (key === 'max_tokens' || Object.hasOwn(body, key)) {
          body[key] = Number.isSafeInteger(body[key]) && body[key] > 0 ? Math.min(body[key], cap) : cap;
        }
      }
      if (body.seed === undefined && Number.isSafeInteger(seed)) body.seed = seed;
      body.chat_template_kwargs = { enable_thinking: false, ...body.chat_template_kwargs };
      for (;;) {
        const result = await upstreamRequest(target, 'POST', CHAT, JSON.stringify(body), controller.signal, authHeaders);
        if (result.status !== 200) return reply(result.status, result.headers, result.body);
        let answer;
        try {
          answer = JSON.parse(result.body);
        } catch {
          return fail(502, 'upstream completion was cut or invalid');
        }
        usage = answer?.usage;
        if (typeof answer?.id !== 'string' || !answer.id || typeof answer.model !== 'string' || !answer.model ||
            !Number.isSafeInteger(answer.created) || answer.created < 0 ||
            !Array.isArray(answer.choices) || !answer.choices.length || answer.choices.some(choice =>
              !choice?.message || typeof choice.message !== 'object' || Array.isArray(choice.message) ||
              !Number.isSafeInteger(choice.index) || choice.index < 0 ||
              typeof choice.finish_reason !== 'string' || !choice.finish_reason ||
              (Array.isArray(choice.message.tool_calls) && choice.message.tool_calls.some(call =>
                typeof call?.id !== 'string' || !call.id.trim())))) {
          return fail(502, 'upstream completion was incomplete');
        }
        if (answer.choices.some(choice =>
            (choice.finish_reason === 'stop' || choice.finish_reason === 'length') &&
            (!Array.isArray(choice.message.tool_calls) || choice.message.tool_calls.length === 0) &&
            (typeof choice.message.content !== 'string' || !choice.message.content.trim()))) {
          return reply(502, {
            'content-type': 'application/json',
            'x-local-builder-empty-stop': '1',
          }, JSON.stringify({ error: { code: 'empty_stop', message: 'upstream completion was empty (empty_stop)' } }));
        }
        const error = repairAnswer(answer);
        if (!error) {
          const streaming = input.stream === true;
          return reply(200, {
            'content-type': streaming ? 'text/event-stream' : 'application/json',
          }, streaming ? replay(answer) : JSON.stringify(answer));
        }
        if (retries === 2) return fail(422, 'invalid tool arguments after correction');
        if (!reserveCorrection) return fail(429, 'correction budget exhausted');
        try {
          const activity = await fetchActivity(controller.signal);
          if (activity.status !== 200 || JSON.parse(activity.body)?.others_active !== false) {
            return fail(503, 'upstream activity prevents correction');
          }
        } catch {
          return fail(503, 'upstream activity prevents correction');
        }
        if (!await reserveCorrection()) return fail(429, 'correction budget exhausted');
        retries++;
        body.messages = [...input.messages, { role: 'user',
          content: 'Tool arguments had a JSON parse error: "' + error + '". Return one valid JSON object per tool call.' }];
      }
    } catch {
      if (!res.destroyed && !res.headersSent) fail(502, 'upstream connection failed or was cut');
    } finally {
      clearTimeout(deadline);
      if (ownsChat) chatting = false;
      const count = key => Number.isSafeInteger(usage?.[key]) ? usage[key] : 0;
      log(JSON.stringify({ time: new Date().toISOString(), status: res.headersSent ? res.statusCode : 0,
        prompt_tokens: count('prompt_tokens'), completion_tokens: count('completion_tokens'), retries }));
    }
  });
  server.on('connect', (_req, socket) => socket.end('HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n'));
  server.maxConnections = 16;
  server.setTimeout(420_000, socket => socket.destroy());
  return server;
}

if (require.main === module) {
  const { values } = parseArgs({ options: {
    upstream: { type: 'string' },
    port: { type: 'string' },
    cap: { type: 'string' },
    'token-file': { type: 'string' },
    'queue-path': { type: 'string' },
    'queue-upstream': { type: 'string' },
    seed: { type: 'string' },
  } });
  const port = Number(values.port ?? process.env.BUILDER_SHIM_PORT);
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error('a shim port is required');
  const seedRaw = values.seed ?? process.env.BUILDER_SEED;
  const seed = seedRaw !== undefined && seedRaw !== '' ? Number(seedRaw) : undefined;
  createShim({
    upstream: values.upstream ?? process.env.BUILDER_GATE,
    cap: Number(values.cap ?? process.env.BUILDER_TOKEN_CAP ?? 2048),
    tokenFile: values['token-file'] ?? process.env.BUILDER_TOKEN_FILE,
    queuePath: values['queue-path'] ?? process.env.BUILDER_QUEUE_PATH ?? '/activity',
    queueUpstream: values['queue-upstream'] ?? process.env.BUILDER_QUEUE_UPSTREAM,
    ...(Number.isSafeInteger(seed) ? { seed } : {}),
  }).listen(port, LOOPBACK);
}

module.exports = { createShim, upstreamRequest, readTokenFile, adaptQueue };
