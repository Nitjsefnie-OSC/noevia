//! A project's chat list: core routes/projects.cjs `GET` and `POST /api/projects/{id}/chats`, with
//! the store calls they make (projects.cjs `getProject`, `loadChats`, `saveChats`,
//! `chatIdsElsewhere`, `saveProjects`) and chat-lists.cjs `mergeChats`, answer for answer.
//!
//! - GET: `{ chats }`, the project's chat metas that are objects with a string id. `getProject`'s
//!   own writes come first: a standalone chat's context project still on the template's
//!   `routing: 'manual'` is healed to `auto` (#352), and the project's instruction skills are
//!   reconciled; Node saves either change, so Rust writes it too.
//! - POST `{ chats: [...] }`: each meta normalised as Node does (id reduced to `[A-Za-z0-9_-]`, 80
//!   units; title 120 and preview 200 UTF-16 units; `mode: 'cowork'` kept for an admin only), then
//!   merged into the stored list: same-id entries replaced keeping the stored frame, routing flags
//!   and first `createdAt`; tombstoned ids (deleted-chats.json) never come back; ids another list
//!   of the account holds (its free chats, its other projects) are skipped and reported
//!   (`skipped`, #765); newest first, never cut (#4710). Then every project's instruction skills are
//!   reconciled (`saveProjects`) and the file is written under the lock shared with Node.
//! - Only reading the request is a 400 (`invalid JSON`; `chats array required` for any body that
//!   is not an object with a `chats` array, `null` included). A save that fails once the request
//!   was understood answers as core http.cjs `saveFailureReply` (#1406): a busy store 503
//!   `PROJECTS_BUSY` with `Retry-After: 1`, a removed account 410, anything else 500 `could not
//!   save the chats; nothing was changed`.
//!
//! Untrusted input it hardens: the project id from the URL (`decodeURIComponent`, compared, never
//! a path), the JSON body (at most 1 MiB, Node's readBody limit; lone surrogates kept
//! as Node keeps them), and the stored lists it reads back.
//!
//! Stricter than Node, as refusals: a stored list or meta of a shape Node never writes (a chat
//! whose `updatedAt` is a string or an object, which Node's sort would order inconsistently), a
//! number past the `f64` range in the body (Node: `Infinity`, 400 here), and a body or file
//! holding a character of U+10F800..=U+10FFFF ([`js_json::wtf16`]).

use crate::frame;
use crate::js;
use crate::skills;
use crate::store::{self, StoreError};
use crate::{Ctx, Reply};
use js_json::wtf16;
use js_json::JValue;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// http.cjs readBody's default limit.
pub const BODY_LIMIT: usize = 1024 * 1024;
/// chat-lists.cjs tombstoneFile.
pub const TOMBSTONES_FILE: &str = "deleted-chats.json";
/// workspace.cjs free chats.
pub const FREE_CHATS_FILE: &str = "free-chats.json";
const CONTEXT_PREFIX: &str = "cowork-chat-context-";

pub(crate) fn store_failure(e: &StoreError) -> Reply {
    crate::assets::store_failure(e)
}

pub(crate) fn invalid_json() -> Reply {
    Reply::error(400, "invalid JSON")
}

/// routes/projects.cjs's `saveFailureReply` message for a project's chat list.
pub const CHATS_SAVE_FAILED: &str = "could not save the chats; nothing was changed";

/// core http.cjs `saveFailureReply(json, res, err, fallback)` (#1406/#1419): the answer to a save
/// that failed after the request was understood. Never a 400: the error's own status is kept (a
/// busy store's 503 `PROJECTS_BUSY`, which says when to retry, and `assertActive`'s 410), and
/// anything else is a 500 with the route's fixed message, so no internal error text is shown.
pub(crate) fn save_failure(e: &StoreError, fallback: &str) -> Reply {
    match e {
        // rust-projects.cjs busy(): its message and code, and the Retry-After json() is given.
        StoreError::Busy => {
            let mut text = String::from("{\"error\":");
            js_json::quote("The project store is busy. Try again shortly.", &mut text);
            text.push_str(",\"code\":\"PROJECTS_BUSY\"}");
            Reply {
                status: 503,
                body: crate::Body::Bytes {
                    headers: vec![
                        ("content-type", "application/json".into()),
                        ("cache-control", "no-store".into()),
                        ("retry-after", "1".into()),
                    ],
                    bytes: text.into_bytes(),
                },
            }
        }
        // workspace.cjs assertActive: status 410 and no code.
        StoreError::Gone => Reply::error(410, "account no longer exists"),
        _ => Reply::error(500, fallback),
    }
}

/// [`save_failure`] for a failure inside the save that is not the store's (Node's catch gets a
/// TypeError, or this port refuses a shape there): the route's fixed 500.
pub(crate) fn save_failed(fallback: &str) -> Reply {
    Reply::error(500, fallback)
}

/// `'key' in o` for a value from JSON.parse (own keys only: Object.prototype has none of the
/// names asked here).
fn has(o: &JValue, key: &str) -> bool {
    matches!(o, JValue::Obj(items) if items.iter().any(|(k, _)| k == key))
}

fn remove(o: &mut JValue, key: &str) {
    if let JValue::Obj(items) = o {
        items.retain(|(k, _)| k != key);
    }
}

/// `PROJECTS.find((p) => p.id === id)`: `Err` where JS throws (a `null` entry before the match).
pub(crate) fn locate(projects: &[JValue], id: &str) -> Result<Option<usize>, ()> {
    for (i, p) in projects.iter().enumerate() {
        if p.is_nullish() {
            return Err(());
        }
        if p.get("id").as_str() == Some(id) {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

/// What `getProject` does to the project it returns.
pub(crate) struct Effects {
    /// The project as Node holds it afterwards (reconcile always assigns `instructionSkills`).
    pub(crate) memory: JValue,
    /// What Node saved, if it saved: after the heal, then again after reconcile when that changed
    /// something. (An unchanged reconcile is not saved, though Node keeps its assignment.)
    pub(crate) saved: Option<JValue>,
}

pub(crate) fn get_project_effects(project: &JValue) -> Result<Effects, skills::Unsupported> {
    let mut memory = project.clone();
    let mut saved = None;
    let heal = !memory.get("routingChosen").truthy()
        && memory.get("routing").as_str() == Some("manual")
        && memory
            .get("id")
            .as_str()
            .is_some_and(|id| id.starts_with(CONTEXT_PREFIX));
    if heal {
        store::set(&mut memory, "routing", JValue::Str("auto".into()));
        saved = Some(memory.clone());
    }
    if skills::reconcile(&mut memory)? {
        saved = Some(memory.clone());
    }
    Ok(Effects { memory, saved })
}

/// `sanitizeChats(chats)`: `Err` where JS throws (a truthy non-array has no `filter`).
pub(crate) fn sanitize(chats: &JValue) -> Result<Vec<JValue>, ()> {
    match chats {
        JValue::Arr(items) => Ok(items
            .iter()
            .filter(|c| c.is_object() && c.get("id").as_str().is_some())
            .cloned()
            .collect()),
        v if !v.truthy() => Ok(Vec::new()),
        _ => Err(()),
    }
}

fn chats_reply(project: &JValue) -> Reply {
    let Ok(chats) = sanitize(project.get("chats")) else {
        return Reply::internal();
    };
    let out = JValue::obj([("chats", JValue::Arr(chats))]);
    Reply::json(200, wtf16::stringify(&out).unwrap_or_default())
}

/// GET /api/projects/{id}/chats.
pub fn get(ctx: Ctx<'_>, raw_project: &str) -> Reply {
    let Some(id) = js::decode_uri_component(raw_project) else {
        return Reply::internal();
    };
    match get_project(ctx, &id) {
        Ok(Some(project)) => chats_reply(&project),
        Ok(None) => Reply::error(404, "no such project"),
        Err(reply) => reply,
    }
}

/// core projects.cjs `getProject(id)` for a front route that reads one project: the project as Node
/// returns it (`Ok(None)`: no such project), with its self-heal saved as Node saves it (the heal and
/// the skills reconcile, done again on the file as it is now, under the lock). `Err` is the reply a
/// store failure or a list Node cannot hold answers.
pub fn get_project(ctx: Ctx<'_>, id: &str) -> Result<Option<JValue>, Reply> {
    let dir = store::user_dir(ctx.data_dir, ctx.user_id).map_err(|e| store_failure(&e))?;
    let projects = store::read(&dir).map_err(|e| store_failure(&e))?;
    let project = match locate(&projects, id) {
        Err(()) => return Err(Reply::internal()),
        Ok(None) => return Ok(None),
        Ok(Some(i)) => projects.get(i).ok_or_else(Reply::internal)?,
    };
    match get_project_effects(project) {
        Err(_) => return Err(Reply::internal()),
        Ok(Effects {
            memory,
            saved: None,
        }) => return Ok(Some(memory)),
        Ok(_) => {}
    }
    // getProject saved: do it again on the file as it is now, under the lock.
    let saved = store::update(&dir, ctx.switch, |projects| match locate(projects, id) {
        Err(()) => (Err(Reply::internal()), false),
        Ok(None) => (Ok(None), false),
        Ok(Some(i)) => match projects.get_mut(i) {
            None => (Err(Reply::internal()), false),
            Some(p) => match get_project_effects(p) {
                Err(_) => (Err(Reply::internal()), false),
                Ok(Effects { memory, saved }) => {
                    let changed = saved.is_some();
                    if let Some(v) = saved {
                        *p = v;
                    }
                    (Ok(Some(memory)), changed)
                }
            },
        },
    });
    match saved {
        Ok(result) => result,
        Err(e) => Err(store_failure(&e)),
    }
}

/// Why a chat-list POST body gave no metas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Incoming {
    /// The request itself is bad, before core's `try`: this 400.
    Request(Reply),
    /// Building the metas threw inside core's `try` (a title or preview `String()` cannot
    /// convert): its catch, `saveFailureReply`'s 500 (#1406/#1419).
    Throw,
}

/// The POST body's metas as routes/projects.cjs builds them.
fn incoming(
    body: &[u8],
    admin: bool,
    now_ms: i64,
    per_chat_model: bool,
) -> Result<Vec<JValue>, Incoming> {
    incoming_metas_with(body, admin, now_ms, "New task", per_chat_model)
}

/// The routings a chat may hold, the words a project uses (`routing: 'auto' | 'manual'`).
const CHOICE_ROUTINGS: [&str; 2] = ["auto", "manual"];
/// The longest model name a chat holds, in UTF-16 units (the POST /api/chat body's bound too).
pub const CHAT_MODEL_MAX: usize = 400;

fn choice_routing(v: &JValue) -> Option<&str> {
    v.as_str().filter(|r| CHOICE_ROUTINGS.contains(r))
}

fn choice_model(v: &JValue) -> Option<&str> {
    v.as_str()
        .filter(|m| !m.is_empty() && m.encode_utf16().count() <= CHAT_MODEL_MAX)
}

/// A provider row id as the gateway and core read one (`[A-Za-z0-9._-]{1,64}`, nothing path-like).
fn source_row_ok(row: &str) -> bool {
    (1..=64).contains(&row.len())
        && row != "."
        && !row.contains("..")
        && row
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// noevia#4074: where the chat's model is: "local" (this box), `cli:<row>` or `provider:<row>`.
fn choice_source(v: &JValue) -> Option<&str> {
    v.as_str().filter(|s| {
        *s == "local"
            || s.strip_prefix("cli:")
                .or_else(|| s.strip_prefix("provider:"))
                .is_some_and(source_row_ok)
    })
}

/// noevia#4074: a chat's own reasoning effort.
fn choice_effort(v: &JValue) -> Option<&str> {
    v.as_str()
        .filter(|e| ["default", "low", "high"].contains(e))
}

/// Per-chat model choice (`perChatModel`): the `routing`, `model`, `source` and `effort` an incoming meta carries. A
/// valid value is kept; a JSON `null` is kept as the "clear" marker [`keep_choice`] reads; anything
/// else (an unknown routing, a non-string or over-long model) is left out, as a non-boolean
/// `forceLocal` is, so the stored choice stands.
fn incoming_choice(c: &JValue, meta: &mut Vec<(String, JValue)>) {
    for (key, valid) in [
        ("routing", choice_routing(c.get("routing")).is_some()),
        ("model", choice_model(c.get("model")).is_some()),
        ("source", choice_source(c.get("source")).is_some()),
        ("effort", choice_effort(c.get("effort")).is_some()),
    ] {
        if valid {
            meta.push((key.to_string(), c.get(key).clone()));
        } else if has(c, key) && c.get(key) == &JValue::Null {
            meta.push((key.to_string(), JValue::Null));
        }
    }
}

/// Per-chat model choice: the `routing` and `model` the saved chat ends with. An absent key keeps
/// the stored value, a `null` clears it; a manual choice needs a model (without one it is dropped),
/// an Auto choice holds none (a stored model is dropped when Auto is chosen), and a model alone
/// means manual, as a POST /api/chat body does.
fn keep_choice(next: &mut JValue, current: Option<&JValue>, chat: &JValue) {
    let stored = |k: &str| current.map(|c| c.get(k));
    let routing_in = choice_routing(chat.get("routing")).map(str::to_owned);
    let routing_clear = has(chat, "routing") && chat.get("routing") == &JValue::Null;
    let model_in = choice_model(chat.get("model")).map(str::to_owned);
    let model_clear = has(chat, "model") && chat.get("model") == &JValue::Null;
    let source_in = choice_source(chat.get("source")).map(str::to_owned);
    // A source names where its model is: saved without a routing, the two are a manual pick, over a stored Auto.
    let picked = routing_in.is_none() && source_in.is_some();
    let mut routing = if routing_clear {
        None
    } else {
        routing_in.or_else(|| {
            stored("routing")
                .and_then(choice_routing)
                .map(str::to_owned)
        })
    };
    let mut model = if model_clear || (routing_clear && model_in.is_none()) {
        None
    } else {
        model_in
            .clone()
            .or_else(|| stored("model").and_then(choice_model).map(str::to_owned))
    };
    if model_in.is_some() && (routing.is_none() || picked) {
        routing = Some("manual".to_string());
    }
    if routing.as_deref() == Some("auto") {
        model = None;
    }
    if routing.as_deref() == Some("manual") && model.is_none() {
        routing = None;
    }
    if routing.is_none() {
        model = None;
    }
    // noevia#4074: the source belongs to the model: a model saved without one that differs from the stored one is
    // local, so a source never sticks to another model. "local" is not stored.
    let source_clear = has(chat, "source") && chat.get("source") == &JValue::Null;
    let kept_model = model_in
        .as_deref()
        .is_none_or(|m| stored("model").and_then(choice_model) == Some(m));
    let source = match source_in {
        _ if model.is_none() || source_clear => None,
        Some(s) => Some(s),
        None if kept_model => stored("source").and_then(choice_source).map(str::to_owned),
        None => None,
    }
    .filter(|s| s != "local");
    let effort = if has(chat, "effort") && chat.get("effort") == &JValue::Null {
        None
    } else {
        choice_effort(chat.get("effort"))
            .or_else(|| stored("effort").and_then(choice_effort))
            .map(str::to_owned)
    };
    for (key, value) in [
        ("routing", routing),
        ("model", model),
        ("source", source),
        ("effort", effort),
    ] {
        match value {
            Some(v) => store::set(next, key, JValue::Str(v)),
            None => remove(next, key),
        }
    }
}

/// A chat-list POST body's metas as core builds them (routes/projects.cjs for a project's list,
/// routes/chat-lists.cjs for the free list: the same normalisation, `untitled` the only
/// difference).
#[cfg(test)]
pub(crate) fn incoming_metas(
    body: &[u8],
    admin: bool,
    now_ms: i64,
    untitled: &str,
) -> Result<Vec<JValue>, Incoming> {
    incoming_metas_with(body, admin, now_ms, untitled, false)
}

/// [`incoming_metas`] with the per-chat model switch (`perChatModel`): on, a meta also carries its
/// `routing` and `model`; off, they are dropped as every unknown field is (today's behaviour).
pub(crate) fn incoming_metas_with(
    body: &[u8],
    admin: bool,
    now_ms: i64,
    untitled: &str,
    per_chat_model: bool,
) -> Result<Vec<JValue>, Incoming> {
    let body = wtf16::parse(&String::from_utf8_lossy(body))
        .map_err(|_| Incoming::Request(invalid_json()))?;
    // `!body || typeof body !== 'object' || !Array.isArray(body.chats)`, before the `try` (#1406):
    // a `null` body is this 400 too, no longer a TypeError caught as `invalid JSON`.
    let chats = match &body {
        JValue::Obj(_) | JValue::Arr(_) => match body.get("chats") {
            JValue::Arr(chats) => chats,
            _ => return Err(Incoming::Request(Reply::error(400, "chats array required"))),
        },
        _ => return Err(Incoming::Request(Reply::error(400, "chats array required"))),
    };
    let mut out = Vec::new();
    for c in chats
        .iter()
        .filter(|c| c.is_object() && c.get("id").as_str().is_some())
    {
        let id: String = js::id_chars(c.get("id").as_str().unwrap_or(""))
            .chars()
            .take(80)
            .collect();
        let text = |key: &str, fallback: &str, cap: usize| -> Result<String, Incoming> {
            let v = c.get(key);
            let s = if v.truthy() {
                js_json::to_js_string(v).map_err(|_| Incoming::Throw)?
            } else {
                fallback.to_string()
            };
            Ok(wtf16::slice(&s, cap))
        };
        let title = text("title", untitled, 120)?;
        let updated = c.get("updatedAt").as_num().unwrap_or(now_ms as f64);
        let preview = text("preview", "", 200)?;
        let mut meta = vec![
            ("id".to_string(), JValue::Str(id)),
            ("title".to_string(), JValue::Str(title)),
            ("updatedAt".to_string(), JValue::Num(updated)),
            ("preview".to_string(), JValue::Str(preview)),
            (
                "pinned".to_string(),
                JValue::Bool(c.get("pinned") == &JValue::Bool(true)),
            ),
            (
                "archived".to_string(),
                JValue::Bool(c.get("archived") == &JValue::Bool(true)),
            ),
        ];
        if has(c, "frame") {
            meta.push(("frame".to_string(), c.get("frame").clone()));
        }
        for key in ["forceLocal", "allowCloud"] {
            if let Some(b) = c.get(key).as_bool() {
                meta.push((key.to_string(), JValue::Bool(b)));
            }
        }
        if per_chat_model {
            incoming_choice(c, &mut meta);
        }
        if let Some(n) = c.get("createdAt").as_num().filter(|n| n.is_finite()) {
            meta.push(("createdAt".to_string(), JValue::Num(n)));
        }
        if admin && c.get("mode").as_str() == Some("cowork") {
            meta.push(("mode".to_string(), JValue::Str("cowork".into())));
        }
        out.push(JValue::Obj(meta));
    }
    Ok(out)
}

/// Why the part of the POST inside Node's `try` did not complete. Both answer
/// `saveFailureReply`'s fixed 500 (#1406/#1419); before core d1e998b Node's catch made a throw
/// there a 400 `invalid JSON`.
pub(crate) enum SaveFailure {
    /// Node throws there (a TypeError: no status, so its catch answers the fixed 500).
    Throw,
    /// Data Node never writes and this port does not reproduce: refused with the same 500.
    Unsupported,
}

/// chat-lists.cjs `withKeptFields(current, chat)`; with `per_chat_model` it also settles the chat's
/// own `routing` and `model` ([`keep_choice`]).
fn with_kept_fields(current: Option<&JValue>, chat: &JValue, per_chat_model: bool) -> JValue {
    let mut next = chat.clone();
    if per_chat_model {
        keep_choice(&mut next, current, chat);
    }
    let cur_has = |k: &str| current.is_some_and(|c| has(c, k));
    let cur_get = |k: &str| current.map_or(JValue::Undefined, |c| c.get(k).clone());
    if !has(chat, "frame") {
        if cur_has("frame") {
            store::set(&mut next, "frame", cur_get("frame"));
        }
    } else if chat.get("frame") != &JValue::Null {
        match frame::normalize(chat.get("frame")) {
            Some(f) => store::set(&mut next, "frame", f),
            None if cur_has("frame") => store::set(&mut next, "frame", cur_get("frame")),
            None => remove(&mut next, "frame"),
        }
    }
    for key in ["forceLocal", "allowCloud"] {
        let stored = cur_get(key);
        if !has(chat, key) {
            if stored.as_bool().is_some() {
                store::set(&mut next, key, stored);
            }
        } else if chat.get(key).as_bool().is_none() {
            if stored.as_bool().is_some() {
                store::set(&mut next, key, stored);
            } else {
                remove(&mut next, key);
            }
        }
    }
    let finite = |v: &JValue| v.as_num().filter(|n| n.is_finite());
    // When the chat was listed again: the server's own note, which no client sends.
    match finite(&cur_get(crate::retention::RESTORED_AT)) {
        Some(n) => store::set(&mut next, crate::retention::RESTORED_AT, JValue::Num(n)),
        None if current.is_some() => remove(&mut next, crate::retention::RESTORED_AT),
        None => {}
    }
    let created = finite(&cur_get("createdAt")).or_else(|| finite(chat.get("createdAt")));
    match created {
        Some(n) => store::set(&mut next, "createdAt", JValue::Num(n)),
        None => remove(&mut next, "createdAt"),
    }
    next
}

/// `(chat.updatedAt || 0)` as the sort compares it; `None` where JS would compare NaN (an
/// inconsistent comparator: V8's order then is its algorithm's, not reproduced here).
fn sort_key(chat: &JValue) -> Option<f64> {
    match chat.get("updatedAt") {
        v if !v.truthy() => Some(0.0),
        JValue::Num(n) => Some(*n),
        JValue::Bool(true) => Some(1.0),
        _ => None,
    }
}

/// chat-lists.cjs `mergeChats(current, incoming, tombstones, elsewhere)`; `current` is the stored
/// list's items (objects with a string id are kept).
pub(crate) fn merge_chats(
    current: &[JValue],
    incoming: &[JValue],
    tombstones: &HashSet<String>,
    elsewhere: &HashSet<String>,
) -> Result<Vec<JValue>, SaveFailure> {
    merge_chats_with(current, incoming, tombstones, elsewhere, false)
}

/// [`merge_chats`] with the per-chat model switch (`perChatModel`).
pub(crate) fn merge_chats_with(
    current: &[JValue],
    incoming: &[JValue],
    tombstones: &HashSet<String>,
    elsewhere: &HashSet<String>,
    per_chat_model: bool,
) -> Result<Vec<JValue>, SaveFailure> {
    // A Map keyed by id: a replaced entry keeps its place, a new one goes last.
    let mut list: Vec<JValue> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    fn upsert(list: &mut Vec<JValue>, index: &mut HashMap<String, usize>, id: &str, v: JValue) {
        match index.get(id).and_then(|&i| list.get_mut(i)) {
            Some(slot) => *slot = v,
            None => {
                index.insert(id.to_string(), list.len());
                list.push(v);
            }
        }
    }
    for chat in current {
        if let Some(id) = chat.get("id").as_str() {
            if chat.is_object() && !tombstones.contains(id) {
                upsert(&mut list, &mut index, id, chat.clone());
            }
        }
    }
    for chat in incoming {
        let Some(id) = chat.get("id").as_str() else {
            continue;
        };
        if id.is_empty() || tombstones.contains(id) || elsewhere.contains(id) {
            continue;
        }
        let stored = index.get(id).and_then(|&i| list.get(i));
        let next = with_kept_fields(stored, chat, per_chat_model);
        upsert(&mut list, &mut index, id, next);
    }
    let mut keyed = Vec::with_capacity(list.len());
    for chat in list {
        let key = sort_key(&chat).ok_or(SaveFailure::Unsupported)?;
        keyed.push((key, chat));
    }
    // Array.prototype.sort is stable; (b - a) puts the newest first; -0 and 0 compare equal.
    keyed.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    // Never cut (#4710): only a delete takes a chat out of its list.
    Ok(keyed.into_iter().map(|(_, chat)| chat).collect())
}

/// The ids of a list's chats as `for (const c of list) if (c && typeof c.id === 'string')` reads
/// them; `Err` where `for...of` throws (a truthy value that is not iterable).
pub(crate) fn list_ids(list: &JValue, into: &mut HashSet<String>) -> Result<(), ()> {
    match list {
        JValue::Arr(items) => {
            for c in items {
                if let Some(id) = c.get("id").as_str() {
                    into.insert(id.to_string());
                }
            }
            Ok(())
        }
        // A string iterates its characters, none of which has an id.
        JValue::Str(_) => Ok(()),
        v if !v.truthy() => Ok(()),
        _ => Err(()),
    }
}

/// `saveChats(projectId, chats)` from `chatIdsElsewhere` on, and the `saveProjects` it ends with:
/// `memory` (the project as `getProject` left it, at `projects[at]`) gets the merged list and every
/// project is reconciled. Nothing is changed unless all of it succeeds. Returns `skipped`.
pub(crate) fn save_chats(
    dir: &Path,
    projects: &mut [JValue],
    at: usize,
    memory: JValue,
    incoming: &[JValue],
) -> Result<Vec<String>, SaveFailure> {
    save_chats_with(dir, projects, at, memory, incoming, false)
}

/// [`save_chats`] with the per-chat model switch (`perChatModel`).
pub(crate) fn save_chats_with(
    dir: &Path,
    projects: &mut [JValue],
    at: usize,
    memory: JValue,
    incoming: &[JValue],
    per_chat_model: bool,
) -> Result<Vec<String>, SaveFailure> {
    let list_id = memory.get("id").as_str().unwrap_or("").to_string();
    // chatIdsElsewhere(p.id): the free chats, then every other project's chats.
    let mut elsewhere = HashSet::new();
    let free =
        store::read_json(&dir.join(FREE_CHATS_FILE)).map_err(|_| SaveFailure::Unsupported)?;
    // workspace.cjs loads a free-chats.json that is not a list (null, an object, a string, a
    // number) as an empty list (#1420), and readJson's fallback for a missing file is [] too.
    if let Some(v @ JValue::Arr(_)) = free {
        list_ids(&v, &mut elsewhere).map_err(|()| SaveFailure::Throw)?;
    }
    for (i, p) in projects.iter().enumerate() {
        let p = if i == at { &memory } else { p };
        if p.truthy() && p.get("id").as_str() != Some(list_id.as_str()) {
            list_ids(p.get("chats"), &mut elsewhere).map_err(|()| SaveFailure::Throw)?;
        }
    }
    let tombstones = read_tombstones(dir)?;
    let merged = match memory.get("chats") {
        JValue::Arr(items) => {
            merge_chats_with(items, incoming, &tombstones, &elsewhere, per_chat_model)?
        }
        v if !v.truthy() || matches!(v, JValue::Str(_)) => {
            merge_chats_with(&[], incoming, &tombstones, &elsewhere, per_chat_model)?
        }
        _ => return Err(SaveFailure::Throw),
    };
    let mut target = memory;
    store::set(&mut target, "chats", JValue::Arr(merged));
    // saveProjects(PROJECTS): reconcile runs on every project (a TypeError on one Node cannot
    // reconcile, inside the route's try). Planned for all before any is changed.
    let mut plans = Vec::with_capacity(projects.len());
    for (i, p) in projects.iter().enumerate() {
        let p = if i == at { &target } else { p };
        plans.push(skills::plan(p).map_err(|_| SaveFailure::Throw)?);
    }
    if let Some(slot) = projects.get_mut(at) {
        *slot = target;
    }
    for (p, plan) in projects.iter_mut().zip(plans) {
        if let skills::Plan::Set { value, .. } = plan {
            store::set(p, "instructionSkills", value);
        }
    }
    Ok(skipped_elsewhere(incoming, &elsewhere))
}

/// chat-lists.cjs `readTombstones(dir)`: the strings of a JSON array in deleted-chats.json;
/// anything else (or no file) is none.
pub(crate) fn read_tombstones(dir: &Path) -> Result<HashSet<String>, SaveFailure> {
    let mut tombstones = HashSet::new();
    if let Some(JValue::Arr(ids)) =
        store::read_json(&dir.join(TOMBSTONES_FILE)).map_err(|_| SaveFailure::Unsupported)?
    {
        for id in ids {
            if let JValue::Str(s) = id {
                tombstones.insert(s);
            }
        }
    }
    Ok(tombstones)
}

/// chat-lists.cjs `skippedElsewhere(incoming, elsewhere)`: the incoming ids another list holds,
/// once each, in order.
pub(crate) fn skipped_elsewhere(incoming: &[JValue], elsewhere: &HashSet<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut skipped = Vec::new();
    for c in incoming {
        if let Some(id) = c.get("id").as_str() {
            if elsewhere.contains(id) && seen.insert(id.to_string()) {
                skipped.push(id.to_string());
            }
        }
    }
    skipped
}

/// `{ ok: true }`, with `skipped` when there are any.
pub(crate) fn saved_reply(skipped: Vec<String>) -> Reply {
    let mut out = vec![("ok".to_string(), JValue::Bool(true))];
    if !skipped.is_empty() {
        out.push((
            "skipped".to_string(),
            JValue::Arr(skipped.into_iter().map(JValue::Str).collect()),
        ));
    }
    Reply::json(200, wtf16::stringify(&JValue::Obj(out)).unwrap_or_default())
}

/// chat.cjs `if (project && !chatId)`: the id a project turn with no chat id gets,
/// `p-${Date.now()}-${Math.random().toString(36).slice(2, 8)}` (six base-36 characters, here from
/// the OS generator).
pub fn new_project_chat_id(now_ms: i64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = format!("p-{now_ms}-");
    let mut n = 0;
    while n < 6 {
        let mut b = [0u8; 1];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut b);
        // 252 = 7 * 36: rejection keeps every digit equally likely.
        let [x] = b;
        if x < 252 {
            if let Some(&d) = DIGITS.get(usize::from(x) % 36) {
                out.push(char::from(d));
                n += 1;
            }
        }
    }
    out
}

/// Why [`create_project_chat`] wrote nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum CreateChatFailure {
    /// The store could not be read, locked or written ([`StoreError`]; nothing written).
    Store,
    /// No such project now, a list Node cannot hold, or the new id did not land in the list
    /// (tombstoned, held by another list, or a stored list this port refuses): nothing written.
    Refused,
}

/// chat.cjs `saveChats(projectId, [{ id: chatId, title: 'New task', updatedAt: Date.now(),
/// preview: '' }])` for a project turn with no chat id, as the native chat preparation makes it:
/// the same projects.cjs `getProject` + `saveChats` + `saveProjects` steps [`post`] runs for
/// `POST /api/projects/{id}/chats` (heal, merge against the stored list, tombstones and the other
/// lists, every project's skills reconciled), in one read-modify-write of projects.json read
/// fresh under the lock shared with Node and written as every projects.json write is. The meta is
/// Node's own object, not a normalised POST body meta. All or nothing: any failure, or a merge
/// that leaves the new id out, writes nothing (the caller then lets core do the turn, so the
/// chat is made once, by one of the two).
pub fn create_project_chat(
    ctx: Ctx<'_>,
    project_id: &str,
    chat_id: &str,
) -> Result<(), CreateChatFailure> {
    let dir = store::user_dir(ctx.data_dir, ctx.user_id).map_err(|_| CreateChatFailure::Store)?;
    let meta = JValue::obj([
        ("id", JValue::Str(chat_id.to_owned())),
        ("title", JValue::Str("New task".to_owned())),
        ("updatedAt", JValue::Num(ctx.now_ms as f64)),
        ("preview", JValue::Str(String::new())),
    ]);
    let saved = store::update(&dir, ctx.switch, |projects| {
        let Ok(Some(at)) = locate(projects, project_id) else {
            return (Err(CreateChatFailure::Refused), false);
        };
        let Some(Ok(Effects { memory, saved })) = projects.get(at).map(get_project_effects) else {
            return (Err(CreateChatFailure::Refused), false);
        };
        let mut next = projects.clone();
        if let (Some(v), Some(slot)) = (saved, next.get_mut(at)) {
            *slot = v;
        }
        match save_chats(&dir, &mut next, at, memory, std::slice::from_ref(&meta)) {
            Ok(skipped) if skipped.is_empty() => {}
            _ => return (Err(CreateChatFailure::Refused), false),
        }
        let landed = matches!(
            next.get(at).map(|p| p.get("chats")),
            Some(JValue::Arr(list)) if list.iter().any(|c| c.get("id").as_str() == Some(chat_id))
        );
        if !landed {
            return (Err(CreateChatFailure::Refused), false);
        }
        *projects = next;
        (Ok(()), true)
    });
    match saved {
        Ok(r) => r,
        Err(_) => Err(CreateChatFailure::Store),
    }
}

/// POST /api/projects/{id}/chats. `body` was read up to [`BODY_LIMIT`]; `over` when it was
/// longer; `admin`: the signed-in user's role is admin (`authn.user.role`).
pub fn post(ctx: Ctx<'_>, raw_project: &str, body: &[u8], over: bool, admin: bool) -> Reply {
    post_with(ctx, raw_project, body, over, admin, false)
}

/// [`post`] with the per-chat model switch (`perChatModel`): on, each saved chat keeps its own
/// `routing` and `model` (`null` clears one); off, they are dropped as before.
pub fn post_with(
    ctx: Ctx<'_>,
    raw_project: &str,
    body: &[u8],
    over: bool,
    admin: bool,
    per_chat_model: bool,
) -> Reply {
    let Some(id) = js::decode_uri_component(raw_project) else {
        return Reply::internal();
    };
    if over {
        return Reply::error(413, "Request exceeds size limit");
    }
    let dir = match store::user_dir(ctx.data_dir, ctx.user_id) {
        Ok(d) => d,
        Err(e) => return store_failure(&e),
    };
    let projects = match store::read(&dir) {
        Ok(p) => p,
        Err(e) => return store_failure(&e),
    };
    match locate(&projects, &id) {
        Err(()) => return Reply::internal(),
        Ok(None) => return Reply::error(404, "no such project"),
        Ok(Some(_)) => {}
    }
    let parsed = incoming(body, admin, ctx.now_ms, per_chat_model);
    let saved = store::update(&dir, ctx.switch, |projects| {
        let at = match locate(projects, &id) {
            Err(()) => return (Reply::internal(), false),
            Ok(None) => return (Reply::error(404, "no such project"), false),
            Ok(Some(at)) => at,
        };
        // getProject, before the body is parsed: its save stands whatever follows.
        let Some(Ok(Effects { memory, saved })) = projects.get(at).map(get_project_effects) else {
            return (Reply::internal(), false);
        };
        let healed = saved.is_some();
        if let (Some(v), Some(slot)) = (saved, projects.get_mut(at)) {
            *slot = v;
        }
        let chats = match &parsed {
            Ok(chats) => chats,
            Err(Incoming::Request(reply)) => return (reply.clone(), healed),
            Err(Incoming::Throw) => return (save_failed(CHATS_SAVE_FAILED), healed),
        };
        // On a failure only getProject's save is written, as in Node (it came first).
        match save_chats_with(&dir, projects, at, memory, chats, per_chat_model) {
            Ok(skipped) => (saved_reply(skipped), true),
            Err(SaveFailure::Throw | SaveFailure::Unsupported) => {
                (save_failed(CHATS_SAVE_FAILED), healed)
            }
        }
    });
    match saved {
        Ok(reply) => reply,
        // The lock, the re-read and the write are saveProjects's, inside core's `try`.
        Err(e) => save_failure(&e, CHATS_SAVE_FAILED),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;
    use crate::{free_chats, Body};

    const USER: &str = "11111111-2222-4333-8444-555555555555";
    const PROJECTS: &str = "{\n  \"projects\": [\n    {\n      \"id\": \"proj-a\",\n      \"name\": \"A\",\n      \"chats\": [],\n      \"instructionSkills\": {}\n    }\n  ]\n}";
    const SAVE: &[u8] = br#"{"chats":[{"id":"c1","title":"T","updatedAt":5}]}"#;

    fn workspace() -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("users").join(USER);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(store::PROJECTS_FILE), PROJECTS).unwrap();
        (root, dir)
    }

    fn ctx(root: &Path) -> Ctx<'_> {
        Ctx {
            data_dir: root,
            user_id: USER,
            switch: server_store::RustProjects::owned(),
            now_ms: 1_700_000_000_000,
        }
    }

    const BUSY: &str =
        r#"{"error":"The project store is busy. Try again shortly.","code":"PROJECTS_BUSY"}"#;

    /// rust-projects.cjs busy() through http.cjs saveFailureReply and json(): 503, its message
    /// and code, and Retry-After: 1 (#1406/#1419).
    fn assert_busy(r: &Reply) {
        assert_eq!(r.status, 503);
        let Body::Bytes { headers, bytes } = &r.body else {
            panic!("a busy save carries Retry-After: {r:?}")
        };
        assert_eq!(
            headers,
            &vec![
                ("content-type", "application/json".to_string()),
                ("cache-control", "no-store".to_string()),
                ("retry-after", "1".to_string()),
            ]
        );
        assert_eq!(std::str::from_utf8(bytes).unwrap(), BUSY);
    }

    #[test]
    fn a_busy_project_store_is_a_503_with_retry_after_and_nothing_changes() {
        let (root, dir) = workspace();
        let _held = crate::lock::acquire(&dir.join(store::PROJECTS_FILE)).unwrap();
        assert_busy(&post(ctx(root.path()), "proj-a", SAVE, false, false));
        assert_eq!(
            std::fs::read_to_string(dir.join(store::PROJECTS_FILE)).unwrap(),
            PROJECTS
        );
    }

    #[test]
    fn a_busy_free_list_is_a_503_with_retry_after_and_nothing_changes() {
        let (root, dir) = workspace();
        let _held = crate::lock::acquire(&dir.join(FREE_CHATS_FILE)).unwrap();
        assert_busy(&free_chats::post(ctx(root.path()), SAVE, false, false));
        assert!(!dir.join(FREE_CHATS_FILE).exists());
    }

    #[test]
    fn save_failures_keep_a_status_or_say_nothing_was_changed() {
        let gone = Reply::error(410, "account no longer exists");
        for fallback in [CHATS_SAVE_FAILED, free_chats::FREE_CHATS_SAVE_FAILED] {
            assert_busy(&save_failure(&StoreError::Busy, fallback));
            assert_eq!(save_failure(&StoreError::Gone, fallback), gone);
            // Anything else never shows its own text and is never a 400.
            for e in [
                StoreError::Io(std::io::Error::other("synthetic disk failure")),
                StoreError::Corrupt,
                StoreError::InvalidUser,
            ] {
                let r = save_failure(&e, fallback);
                assert_eq!(r, Reply::error(500, fallback));
                let Body::Json(text) = &r.body else {
                    panic!("json")
                };
                assert!(!text.contains("synthetic"), "{text}");
            }
        }
        assert_eq!(
            CHATS_SAVE_FAILED,
            "could not save the chats; nothing was changed"
        );
        assert_eq!(
            free_chats::FREE_CHATS_SAVE_FAILED,
            "could not save the free chats; nothing was changed"
        );
    }

    #[test]
    fn only_reading_the_request_is_a_400() {
        let required = Incoming::Request(Reply::error(400, "chats array required"));
        for body in [
            "null",
            "5",
            "0",
            "true",
            "false",
            "\"x\"",
            "\"\"",
            "[]",
            "{}",
            "{\"chats\":null}",
            "{\"chats\":{}}",
            "{\"chats\":\"ab\"}",
        ] {
            assert_eq!(
                incoming_metas(body.as_bytes(), false, 1, "New task"),
                Err(required.clone()),
                "{body}"
            );
        }
        for body in ["", "{", "nul", "{\"chats\":[}"] {
            assert_eq!(
                incoming_metas(body.as_bytes(), false, 1, "New task"),
                Err(Incoming::Request(invalid_json())),
                "{body}"
            );
        }
        // A title String() cannot convert throws inside core's try: the save failure, not a 400.
        assert_eq!(
            incoming_metas(
                br#"{"chats":[{"id":"a","title":{"toString":1}}]}"#,
                false,
                1,
                "New task"
            ),
            Err(Incoming::Throw)
        );
        assert_eq!(
            incoming_metas(br#"{"chats":[]}"#, false, 1, "New task"),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_free_list_that_is_not_a_list_holds_no_ids_for_a_project_save() {
        for stored in [
            "null",
            "{\"a\":1}",
            "5",
            "\"c1\"",
            "{\"length\":1,\"0\":{\"id\":\"c1\"}}",
        ] {
            let (root, dir) = workspace();
            std::fs::write(dir.join(FREE_CHATS_FILE), stored).unwrap();
            let r = post(ctx(root.path()), "proj-a", SAVE, false, false);
            assert_eq!(r, saved_reply(Vec::new()), "{stored}");
            assert!(std::fs::read_to_string(dir.join(store::PROJECTS_FILE))
                .unwrap()
                .contains("\"c1\""));
            // The free list itself is not rewritten by a project's save.
            assert_eq!(
                std::fs::read_to_string(dir.join(FREE_CHATS_FILE)).unwrap(),
                stored
            );
        }
    }
    /// The saved chat's `(routing, model)` after one save over a stored chat, the switch ON.
    fn saved_choice(stored: &str, incoming: &str) -> (Option<String>, Option<String>) {
        let stored = wtf16::parse(stored).unwrap();
        let body = format!(r#"{{"chats":[{{"id":"c1","updatedAt":5{incoming}}}]}}"#);
        let metas = incoming_metas_with(body.as_bytes(), false, 1, "New task", true).unwrap();
        let next = with_kept_fields(Some(&stored), &metas[0], true);
        let text = |k: &str| next.get(k).as_str().map(str::to_owned);
        (text("routing"), text("model"))
    }

    fn first(list: &JValue) -> JValue {
        match list {
            JValue::Arr(items) => items[0].clone(),
            other => panic!("not a list: {other:?}"),
        }
    }

    fn pair(routing: Option<&str>, model: Option<&str>) -> (Option<String>, Option<String>) {
        (routing.map(str::to_owned), model.map(str::to_owned))
    }

    #[test]
    fn a_chats_model_choice_is_kept_replaced_or_cleared() {
        let manual = r#"{"id":"c1","routing":"manual","model":"m"}"#;
        let auto = r#"{"id":"c1","routing":"auto"}"#;
        let none = r#"{"id":"c1"}"#;
        for (stored, incoming, want) in [
            // Chosen, from nothing.
            (
                none,
                r#","routing":"manual","model":"m""#,
                pair(Some("manual"), Some("m")),
            ),
            (none, r#","routing":"auto""#, pair(Some("auto"), None)),
            (none, r#","model":"m""#, pair(Some("manual"), Some("m"))),
            // Absent keeps the stored choice.
            (manual, "", pair(Some("manual"), Some("m"))),
            (auto, "", pair(Some("auto"), None)),
            // Replaced.
            (manual, r#","model":"n""#, pair(Some("manual"), Some("n"))),
            (
                auto,
                r#","routing":"manual","model":"n""#,
                pair(Some("manual"), Some("n")),
            ),
            // Auto holds no model: a stored one is dropped, with or without `model: null`.
            (manual, r#","routing":"auto""#, pair(Some("auto"), None)),
            (
                manual,
                r#","routing":"auto","model":null"#,
                pair(Some("auto"), None),
            ),
            // A null clears; a manual choice needs its model.
            (manual, r#","routing":null"#, pair(None, None)),
            (manual, r#","model":null"#, pair(None, None)),
            (manual, r#","routing":null,"model":null"#, pair(None, None)),
            (auto, r#","routing":"manual""#, pair(None, None)),
            (
                none,
                r#","routing":"manual","model":null"#,
                pair(None, None),
            ),
            // Not valid is as if absent: the stored choice stands.
            (
                manual,
                r#","routing":"fast""#,
                pair(Some("manual"), Some("m")),
            ),
            (
                manual,
                r#","routing":5,"model":5"#,
                pair(Some("manual"), Some("m")),
            ),
            (manual, r#","model":"""#, pair(Some("manual"), Some("m"))),
            (manual, r#","model":["x"]"#, pair(Some("manual"), Some("m"))),
            (none, r#","routing":"fast","model":5"#, pair(None, None)),
        ] {
            assert_eq!(
                saved_choice(stored, incoming),
                want,
                "{stored} + {incoming}"
            );
        }
        let long = "m".repeat(CHAT_MODEL_MAX + 1);
        assert_eq!(
            saved_choice(manual, &format!(r#","model":"{long}""#)),
            pair(Some("manual"), Some("m")),
            "a model over the bound is not saved"
        );
        let fits = "m".repeat(CHAT_MODEL_MAX);
        assert_eq!(
            saved_choice(none, &format!(r#","model":"{fits}""#)),
            pair(Some("manual"), Some(&fits))
        );
    }

    /// noevia#4074: the source goes with its model; the effort is the chat's own.
    #[test]
    fn a_chats_source_stays_with_its_model_and_its_effort_is_kept() {
        let stored =
            r#"{"id":"c1","routing":"manual","model":"m","source":"provider:p","effort":"high"}"#;
        let after = |incoming: &str| {
            let body = format!(r#"{{"chats":[{{"id":"c1","updatedAt":5{incoming}}}]}}"#);
            let metas = incoming_metas_with(body.as_bytes(), false, 1, "New task", true).unwrap();
            let next = with_kept_fields(Some(&wtf16::parse(stored).unwrap()), &metas[0], true);
            let text = |k: &str| next.get(k).as_str().map(str::to_owned);
            (text("model"), text("source"), text("effort"))
        };
        let want = |m: Option<&str>, s: Option<&str>, e: Option<&str>| {
            (
                m.map(str::to_owned),
                s.map(str::to_owned),
                e.map(str::to_owned),
            )
        };
        let kept = want(Some("m"), Some("provider:p"), Some("high"));
        assert_eq!(after(""), kept);
        // Echoing the model alone does not drop its source.
        assert_eq!(after(r#","routing":"manual","model":"m""#), kept);
        assert_eq!(
            after(r#","model":"c","source":"cli:c","effort":"low""#),
            want(Some("c"), Some("cli:c"), Some("low"))
        );
        // Another model saved without a source is local.
        assert_eq!(
            after(r#","model":"n""#),
            want(Some("n"), None, Some("high"))
        );
        for local in [r#","source":"local""#, r#","source":null"#] {
            assert_eq!(after(local), want(Some("m"), None, Some("high")), "{local}");
        }
        assert_eq!(
            after(r#","routing":"auto""#),
            want(None, None, Some("high"))
        );
        assert_eq!(
            after(r#","effort":null"#),
            want(Some("m"), Some("provider:p"), None)
        );
        // Not a source, not an effort: left out, so the stored ones stand.
        assert_eq!(after(r#","source":"elsewhere","effort":"max""#), kept);
    }

    /// A picker that sends a source and a model but no routing still picks, over a stored Auto.
    #[test]
    fn a_source_names_only_this_box_or_a_valid_row() {
        let ok = |s: &str| choice_source(&JValue::Str(s.into())).is_some();
        for good in ["local", "cli:claude-cli", "provider:team.api_2"] {
            assert!(ok(good), "{good}");
        }
        for bad in [
            "",
            "alice",
            "other:row",
            "provider:",
            "provider:.",
            "provider:..",
            "cli:a..b",
            "provider:a b",
            "provider:a/b",
            "provider:a:b",
            &format!("provider:{}", "r".repeat(65)),
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_source_and_model_without_a_routing_win_over_a_stored_auto() {
        let stored = r#"{"id":"c1","routing":"auto"}"#;
        let after = |incoming: &str| {
            let body = format!(r#"{{"chats":[{{"id":"c1","updatedAt":5{incoming}}}]}}"#);
            let metas = incoming_metas_with(body.as_bytes(), false, 1, "New task", true).unwrap();
            let next = with_kept_fields(Some(&wtf16::parse(stored).unwrap()), &metas[0], true);
            let text = |k: &str| next.get(k).as_str().map(str::to_owned);
            (text("routing"), text("model"), text("source"))
        };
        let want = |r: &str, m: Option<&str>, s: Option<&str>| {
            (
                Some(r.to_owned()),
                m.map(str::to_owned),
                s.map(str::to_owned),
            )
        };
        assert_eq!(
            after(r#","source":"provider:p","model":"m""#),
            want("manual", Some("m"), Some("provider:p"))
        );
        assert_eq!(
            after(r#","source":"local","model":"m""#),
            want("manual", Some("m"), None)
        );
        // A named routing stands, and a model alone keeps the stored Auto as before.
        assert_eq!(
            after(r#","routing":"auto","source":"provider:p","model":"m""#),
            want("auto", None, None)
        );
        assert_eq!(after(r#","model":"m""#), want("auto", None, None));
        assert_eq!(after(r#","source":"provider:p""#), want("auto", None, None));
    }

    #[test]
    fn the_choice_is_saved_and_read_back_only_with_the_switch_on() {
        for per_chat in [false, true] {
            for project in [true, false] {
                let (root, dir) = workspace();
                let save = |chat: &str| {
                    let body =
                        format!(r#"{{"chats":[{{"id":"c1","title":"T","updatedAt":5{chat}}}]}}"#);
                    let r = if project {
                        post_with(
                            ctx(root.path()),
                            "proj-a",
                            body.as_bytes(),
                            false,
                            false,
                            per_chat,
                        )
                    } else {
                        free_chats::post_with(
                            ctx(root.path()),
                            body.as_bytes(),
                            false,
                            false,
                            per_chat,
                        )
                    };
                    assert_eq!(r, saved_reply(Vec::new()));
                };
                let stored = || -> JValue {
                    if project {
                        let projects = store::read(&dir).unwrap();
                        first(projects[0].get("chats"))
                    } else {
                        let text = std::fs::read_to_string(dir.join(FREE_CHATS_FILE)).unwrap();
                        first(&wtf16::parse(&text).unwrap())
                    }
                };
                let get = |k: &str| stored().get(k).as_str().map(str::to_owned);
                save(r#","routing":"manual","model":"m""#);
                if per_chat {
                    assert_eq!(
                        (get("routing"), get("model")),
                        pair(Some("manual"), Some("m"))
                    );
                } else {
                    // Off is today's behaviour: the fields are dropped like any unknown one.
                    assert_eq!((get("routing"), get("model")), pair(None, None));
                    assert!(!has(&stored(), "routing") && !has(&stored(), "model"));
                }
                save("");
                assert_eq!(get("model").is_some(), per_chat);
                save(r#","routing":"auto","model":null"#);
                assert_eq!(get("model"), None);
                assert_eq!(get("routing").is_some(), per_chat);
                save(r#","routing":null"#);
                assert_eq!((get("routing"), get("model")), pair(None, None));
            }
        }
    }
}
