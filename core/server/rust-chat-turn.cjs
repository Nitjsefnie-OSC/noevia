'use strict';
// Chat port S5: POST /api/chat is the Rust front's (noevia-rs bins/noevia-server chat_turn.rs, capability
// rust-chat-turn), as a transparent relay. The front answers the session gate (401, CSRF, browser-only) and then
// streams the client's request, unread, to this process's loopback
//
//   POST /internal/chat/turn   x-noevia-store-token: <per-start secret>, x-noevia-chat-user: <the front's user>
//
// which runs the unchanged pipeline as if the request had come straight here: the inference gate (index.cjs
// handleRequest, 503 + Retry-After: 3), authentication of the same credentials, CSRF, the body cap
// (STORED_HISTORY_BYTES, 413), routes/chat.cjs and handleChat. Since chat port S6 the front answers the `llm:` budget
// and routes/chat.cjs's checks first, and sends a Cowork start that passed them to POST /internal/chat/cowork, which is
// accepted here as a relayed turn too (rust-chat-edge.cjs). The answer (JSON or the SSE stream, keep-alive
// comments included) goes back byte for byte, and the front closing this socket is the client leaving (#679).
// The credentials must authenticate as the user the front named, or the request is the 401 of a signed-out one.
//
// Core's inference gate answers before authentication. Since chat port S8 the front takes that gate itself, with an
// admission lease (rust-chat-admission.cjs), before it answers a refusal of its own (401/403) or counts the call, and
// answers the gate's 503 as Node did; the relayed turn carries the lease and does not enter the gate again. The
// precedence a client sees is Node's.
//
// The front's proxied requests carry the client's address (x-noevia-client-ip, x-forwarded-for), and a request with
// either is never the front's own call (trusted-front.cjs). So the relay carries those two under its own names,
// and they are put back, under their usual names, only once the call is trusted: the pipeline then reads the
// client's address exactly as from the proxy. The secret and the user header are removed before anything else
// reads the request.
//
// The public POST is refused here before the gate and authentication, whoever asks, so a stale route table cannot
// make two processes answer a turn. Other methods are not chat turns and keep Node's answers.
const { trustedFront } = require('./trusted-front.cjs');
const edge = require('./rust-chat-edge.cjs');
const wire = require('./rust-chat-wire.cjs');

// The route in routes.toml's spelling, for noevia's deploy/tools/assemble-release.sh.
const OWNED_ROUTES = Object.freeze(new Set(['POST /api/chat']));
const ROUTE_REFUSAL = Object.freeze({ error: 'Chat turns are owned by the Rust front.', code: 'RUST_CHAT_TURN_OWNED' });
const PATH = '/api/chat';
const TURN_PATH = '/internal/chat/turn';
const TOKEN_HEADER = 'x-noevia-store-token';
const USER_HEADER = 'x-noevia-chat-user';
// The client's address as the front's proxy would have sent it, under names trusted-front.cjs does not refuse.
const RELAY_CLIENT_HEADER = 'x-noevia-relay-client-ip';
const RELAY_FORWARDED_HEADER = 'x-noevia-relay-forwarded-for';
const RELAYED = Symbol('noevia.chatTurnRelay');
// Per-chat model choice (noevia-rs chat_model.rs, `perChatModel`): the front sets this on a relayed turn when its switch
// is on, and strips any copy a client sent. Only then does handleChat read the body's `routing` / `model`
// (chat-model-choice.cjs); without it the fields are ignored, exactly as before.
const CHOICE_HEADER = 'x-noevia-chat-choice';
// Set by the front on a relayed turn of a service token (an automation's scoped token): this turn gets no Diary tool,
// whatever the account's own Diary setting says. Honoured only here, behind the per-start secret, and always removed.
const SERVICE_HEADER = 'x-noevia-chat-service';

const owned = (method, pathname) => method === 'POST' && pathname === PATH;

/** Runs before the gate and authentication (index.cjs). A relayed turn passes; an unparseable target falls through. */
function refuseOwned(req, res, { parseRequestUrl, json }) {
  if (req[RELAYED]) return false;
  const url = parseRequestUrl(req);
  if (!url || !owned(req.method, url.pathname)) return false;
  json(res, 503, ROUTE_REFUSAL);
  return true;
}

/** The user the front authenticated this relayed turn as, or null for any other request. */
function relayedUser(req) {
  return (req && req[RELAYED] && req[RELAYED].user) || null;
}

/** The wire this request's events are written on: 'ndjson' for a relayed turn whose front asked for it, else 'sse'. */
function relayedWire(req) {
  return (req && req[RELAYED] && req[RELAYED].wire) || 'sse';
}

/** Whether the front marked this relayed turn as a service token's: the Diary is off for it. */
function relayedService(req) {
  return !!(req && req[RELAYED] && req[RELAYED].service);
}

/**
 * The identity a relayed service-token turn keeps for the whole request: the one index.cjs gave the request scope
 * from the front's user (device-auth serviceIdentity, a member, never an admin). Node cannot re-check an 'nvs_'
 * bearer, so a turn the front deferred (no message, a pinned skill) must reuse it rather than authenticate again.
 * Null for any request that is not a marked relay behind the secret.
 */
function relayedServiceAuthn(req, scopeAuthn) {
  return relayedService(req) && scopeAuthn && scopeAuthn.user && scopeAuthn.user.id === relayedUser(req) && scopeAuthn.user.role !== 'admin' ? scopeAuthn : null;
}

/** Whether the front asked this relayed turn to honour the body's per-chat `routing` / `model`. */
function relayedChoice(req) {
  return !!(req && req[RELAYED] && req[RELAYED].choice);
}

/**
 * The front's loopback calls. `accept` runs first in index.cjs handleRequest and answers:
 *   null      not a relay path; carry on
 *   'turn'    a trusted turn: req is now POST /api/chat with the client's headers, marked with its user
 *   'done'    answered here (anything not from the front gets the 404 of an unknown path, because with file
 *             sharing on this listener is not bound to loopback alone)
 */
function createTurnBridge({ secret, json }) {
  function accept(req, res) {
    const [pathname] = String(req.url || '').split('?');
    if (pathname !== TURN_PATH && pathname !== edge.COWORK_PATH) return null;
    if (!trustedFront(req, secret) || req.method !== 'POST') { json(res, 404, { error: 'Not found' }); return 'done'; }
    // Chat port S6 (rust-chat-edge.cjs): a Cowork start the front's checks passed is a relayed turn too.
    const user = req.headers[USER_HEADER];
    if (typeof user !== 'string' || !user) { json(res, 400, { error: 'A user is required.' }); return 'done'; }
    const client = req.headers[RELAY_CLIENT_HEADER];
    const forwarded = req.headers[RELAY_FORWARDED_HEADER];
    // Chat port S7 (rust-chat-wire.cjs): the wire the front reads this turn's events on.
    const kind = wire.wireOf(req.headers[wire.WIRE_HEADER]);
    // A chat's model choice belongs to a turn only: a relayed Cowork start never honours it (the header is still removed).
    const choice = pathname === TURN_PATH && req.headers[CHOICE_HEADER] === '1';
    const service = req.headers[SERVICE_HEADER] === '1';
    for (const name of [TOKEN_HEADER, USER_HEADER, RELAY_CLIENT_HEADER, RELAY_FORWARDED_HEADER, wire.WIRE_HEADER, CHOICE_HEADER, SERVICE_HEADER]) delete req.headers[name];
    // Owner-loop defence in depth (Spec §1.2 item 6, AT-1): any x-noevia-owner-loop* header
    // confers zero power on /internal/chat/turn and is stripped here.
    require('./owner-loop.cjs').stripOwnerLoopHeaders(req.headers);
    if (typeof client === 'string' && client) req.headers['x-noevia-client-ip'] = client;
    if (typeof forwarded === 'string' && forwarded) req.headers['x-forwarded-for'] = forwarded;
    req.url = PATH;
    req[RELAYED] = { user, cowork: pathname === edge.COWORK_PATH, wire: kind, choice, service };
    return 'turn';
  }
  return { accept };
}

module.exports = {
  OWNED_ROUTES, ROUTE_REFUSAL, PATH, TURN_PATH, TOKEN_HEADER, USER_HEADER, RELAY_CLIENT_HEADER, RELAY_FORWARDED_HEADER,
  CHOICE_HEADER, SERVICE_HEADER, owned, refuseOwned, relayedUser, relayedWire, relayedChoice, relayedService, relayedServiceAuthn, createTurnBridge,
};
