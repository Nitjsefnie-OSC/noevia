'use strict';
// Per-chat model choice on a turn Node runs (noevia-rs chat_model.rs, `perChatModel`). The Rust front's native
// prepare honours a chat's own `routing` / `model`; a turn it defers to Node (brain context, skills ledger, routing
// modes, ...) is relayed with the same body and, when the front's switch is on, the header
// rust-chat-turn.cjs CHOICE_HEADER. Only then are the fields read here; without it they are ignored, as before.
//
// | body                                          | choice                                                   |
// |-----------------------------------------------|----------------------------------------------------------|
// | neither field (or both null)                  | inherit: the project's setting, else the account default |
// | routing "auto" (model absent or null)         | auto: true Auto, even where the project holds a model    |
// | model "<id>" (routing absent or "manual")     | manual: that model, on this box's engine; one this box  |
// |                                               | does not serve falls back to Auto with a model_gone note |
// | anything else                                 | invalid: 400 chat_model_invalid, never ignored           |
//
// noevia#4074: two more fields. `source` says where the model is: absent or "local" is this box (the table above);
// "cli:<row>" is a signed-in CLI subscription and "provider:<row>" any other of the account's providers (an API key,
// a custom endpoint, the ChatGPT sign-in), each with `model` naming that source's model (routing absent or
// "manual"). Such a turn takes the project provider's path, in a project chat or not, and a pick that cannot be used
// is refused: it never falls back to Auto or to another provider. `effort` ("default" | "low" | "high") is this
// chat's reasoning effort, over the project's and the account's.
//
// No model name decides anything here: a manual id is only compared with the served catalogue.

/** The longest `model`, in UTF-16 units: server-projects chats.rs CHAT_MODEL_MAX (what a saved chat holds). */
const MODEL_MAX = 400;
const INVALID_CODE = 'chat_model_invalid';
const NOT_CHAT_CODE = 'chat_model_not_chat';
const INVALID_TEXT = 'The model choice for this chat is not valid. Pick Auto or a model from the list.';
const INHERIT = Object.freeze({ kind: 'inherit', model: null });

const nullish = (v) => v === undefined || v === null;

const SOURCE = /^(cli|provider):([A-Za-z0-9._-]{1,64})$/;
// A provider's model id, as the gateway reads it (noevia-rs gateway.rs provider_model_ok): nothing that reads as a
// path or an address.
const MODEL_ID = /^[A-Za-z0-9._:/-]{1,128}$/;
const EFFORTS = ['default', 'low', 'high'];
const PICK_GONE_TEXT = 'The provider picked for this chat is not available to your account. Nothing was sent. Pick another model.';
const PICK_ENGINE_TEXT = 'Pick a model on this server from the model list by its name. Nothing was sent.';
const PICK_OFF_TEXT = 'The provider picked for this chat is turned off. Nothing was sent. Pick another model.';
const PICK_DIARY_CHAT_TEXT = 'This chat has used your Diary, so it stays on this server. Nothing was sent. Start a new chat to use that model.';
// Its Diary state could not be told (a file that cannot be read): refused as well, but not called a Diary chat.
const PICK_UNCHECKED_CHAT_TEXT = 'This chat could not be checked just now, so nothing was sent. Send it again in a moment, or start a new chat.';
const PICK_DIARY_TEXT = 'Diary chats run only on this server. Nothing was sent. Start a chat outside the Diary to use that model.';
const PICK_TOKEN_TEXT = 'A model from a provider picked in a chat answers only messages you send yourself in the browser.';

/** { cli, rowId } for a source that is not this box, null for this box, undefined for one that is not valid. */
function parseSource(source) {
  if (nullish(source) || source === 'local') return null;
  const m = typeof source === 'string' ? SOURCE.exec(source) : null;
  if (!m || m[2] === '.' || m[2].includes('..')) return undefined;
  return { cli: m[1] === 'cli', rowId: m[2] };
}

const modelIdOk = (id) => MODEL_ID.test(id) && !id.startsWith('/') && !id.includes('//') && !id.includes('..');

/**
 * Why this turn may not use the row getProvider answered for a pick, as { status, error }, or null. getProvider
 * answers the default row for an id the account does not have, so the ids must match. A service token never picks a
 * provider; a paired device never picks a sign-in (`signIn`).
 */
function pickRefusal({ pick, provider, defaultProviderId, cliTurn, signIn, device, service }) {
  if (pick.rowId === defaultProviderId || pick.rowId === 'lemonade') return { status: 409, error: PICK_ENGINE_TEXT };
  // `signIn` covers both the CLI subscriptions and the ChatGPT sign-in; `cliTurn` is the former, which `cli:` names.
  if (!provider || provider.id !== pick.rowId || pick.cli !== cliTurn) return { status: 409, error: PICK_GONE_TEXT };
  if (service || (signIn && device)) return { status: 403, error: PICK_TOKEN_TEXT };
  if (provider.enabled === false) return { status: 409, error: PICK_OFF_TEXT };
  return null;
}

/**
 * The choice a turn's body carries: { kind: 'inherit'|'auto'|'manual', model } or { kind: 'invalid' }. A manual
 * choice of a source that is not this box also carries `pick` ({ cli, rowId }); a named effort is on `effort`.
 */
function parse(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) return INHERIT;
  const invalid = { kind: 'invalid', model: null };
  const r = body.routing, m = body.model;
  let routing = null, model = null;
  if (!nullish(r)) {
    if (r !== 'auto' && r !== 'manual') return invalid;
    routing = r;
  }
  if (!nullish(m)) {
    if (typeof m !== 'string' || !m || m.length > MODEL_MAX) return invalid;
    model = m;
  }
  const source = parseSource(body.source);
  if (source === undefined) return invalid;
  if (!nullish(body.effort) && !EFFORTS.includes(body.effort)) return invalid;
  const effort = nullish(body.effort) ? {} : { effort: body.effort };
  if (source) {
    return routing !== 'auto' && model !== null && modelIdOk(model)
      ? { kind: 'manual', model, pick: source, ...effort }
      : invalid;
  }
  if (routing === null && model === null) return { ...INHERIT, ...effort };
  if (routing === 'auto' && model === null) return { kind: 'auto', model: null, ...effort };
  if (routing !== 'auto' && model !== null) return { kind: 'manual', model, ...effort };
  return invalid;
}

/** The choice for this turn: read only when the front asked for it (`honoured`), else inherit (today's turn). */
function fromTurn(body, honoured) {
  return honoured ? parse(body) : INHERIT;
}

const invalidAnswer = () => ({ error: INVALID_TEXT, code: INVALID_CODE });
/** The note a chat's gone model leaves on the route (noevia-rs chat_prepare_native shape, never a 409): `why` is 'model_gone' for a model that is missing or not listed, 'load_failed' for one that is listed but failed to load. */
const goneNote = (was, now, why = 'model_gone') => ({ role: 'chat', was, now, why });
const notChatAnswer = (model) => ({
  error: `${model} is an embedding, reranking or routing model and cannot answer chat messages — pick a chat model in the model popup.`,
  code: NOT_CHAT_CODE,
});

module.exports = { MODEL_MAX, INVALID_CODE, NOT_CHAT_CODE, INHERIT, parse, fromTurn, invalidAnswer, goneNote, notChatAnswer, pickRefusal, PICK_DIARY_TEXT, PICK_DIARY_CHAT_TEXT, PICK_UNCHECKED_CHAT_TEXT };
