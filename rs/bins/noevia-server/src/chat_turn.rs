//! `POST /api/chat` (chat port S5, capability `rust-chat-turn`; its edge since S6, `rust-chat-edge`; its
//! event stream since S7, `rust-chat-wire`; its admission since S8, `rust-chat-admission`):
//! the front owns the route, answers everything routes/chat.cjs answered before the loop
//! (chat_edge.rs), and relays a turn that passes to Core's loopback `POST /internal/chat/turn` (core
//! rust-chat-turn.cjs), which runs the rest of the unchanged pipeline. Core refuses a POST /api/chat
//! that did not come through here.
//!
//! In order:
//! 1. The request gate, as identity.rs answers it: 401 signed out, 403 `invalid CSRF token`, 403
//!    `browser_session_required`, or 503 if sign-in is unavailable. Answered here before any
//!    admission lease or Node hand-off, so an unauthenticated call never touches Node and still
//!    answers 401/403 when Node is away.
//! 2. Node's inference gate, taken for this call with an admission lease (chat_admission.rs): its 503,
//!    or the lease held while the rest is decided and until the answer has ended.
//! 3. The edge (chat_edge.rs), the gate held: the shared `llm:` budget (429), counted only now, the
//!    body cap (413), JSON and the object (400), the request shape (400), Cowork (403/409) and the
//!    Diary add-on (404).
//! 4. The request, its body as read, to `/internal/chat/turn` (a Cowork start to
//!    `/internal/chat/cowork`, unless the front owns Code: code_routes.rs `cowork` answers it) with the per-start secret, the signed-in user and the admission lease,
//!    which covers Core's turn so that it does not enter the gate again (legacy_proxy.rs `relay`): the
//!    client's headers and credentials ride along, Core authenticates them again and must find the
//!    same user.
//! 5. Core's answer: JSON and the 503 with `Retry-After` byte for byte; a turn's events, which Core
//!    writes as NDJSON for the front since chat port S7, as the event stream the front writes itself
//!    (chat_wire.rs: the headers, one frame per event, the `: keep-alive` comment every 5 s, the end).
//!    The client leaving drops the response, which closes Core's socket (the turn stops and keeps its
//!    interrupted reply, #679).
//!
//! When Core fails before its headers the answer is the proxy's 502 JSON, and so is an event stream
//! Core wrote itself (a Core that is not this front's pair). When the events break after the headers,
//! the client gets the frame index.cjs writes for a handler that throws mid-stream, and the end:
//! `data: {"type":"error","text":"The request could not be completed. Please retry."}`, never half
//! a frame.
use crate::{chat_admission, chat_edge, chat_model, chat_wire, identity, reply, serve::Conn, App};
use axum::{
    body::Body,
    http::{header, HeaderValue, Request, Response, StatusCode},
    response::IntoResponse,
};
use js_json::JValue;
use std::sync::Arc;

pub const PATH: &str = "/api/chat";
/// Core rust-chat-turn.cjs `TURN_PATH`.
pub const TURN_PATH: &str = "/internal/chat/turn";
/// Core rust-chat-turn.cjs `USER_HEADER`: the user the front authenticated.
pub const USER_HEADER: &str = "x-noevia-chat-user";
/// core index.cjs `STORED_HISTORY_BYTES`: routes/chat.cjs refuses a longer body with its 413.
pub const STORED_HISTORY_BYTES: u64 = 32 * 1024 * 1024;
/// Core reads one byte past its cap before it answers that 413.
pub const RELAY_LIMIT: u64 = STORED_HISTORY_BYTES + 1;
/// index.cjs handleRequestScoped's answer once the headers are out (chat_wire.rs writes it).
pub use chat_wire::FAILED_FRAME;
/// The proxy's 502 (legacy_proxy.rs) for a Core that does not answer.
pub(crate) const UNAVAILABLE: &str = "The server is not answering. Please retry.";

fn unavailable() -> Response<Body> {
    reply::error(StatusCode::BAD_GATEWAY, UNAVAILABLE, true)
}

fn sensitive(value: &str) -> Option<HeaderValue> {
    let mut v = HeaderValue::from_str(value).ok()?;
    v.set_sensitive(true);
    Some(v)
}

/// A service token's chat body that asks for the Diary: a space, project, journal or toolbox of it
/// (every duplicate of a key is read, and a value that is not readable counts as asking), or Cowork.
fn service_chat_refused(bytes: &[u8]) -> bool {
    use js_json::raw;
    let Some(raw::Top::Object(fields)) = raw::read(&String::from_utf8_lossy(bytes)) else {
        return false; // not an object: the edge answers it
    };
    fn mentions_diary(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::String(s) => s.to_lowercase().contains("diary"),
            serde_json::Value::Array(items) => items.iter().any(mentions_diary),
            serde_json::Value::Object(map) => map.values().any(mentions_diary),
            _ => false,
        }
    }
    fields.iter().any(|f| {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&f.value) else {
            return true;
        };
        if ["spaceId", "projectId", "turnToolboxes", "toolboxes"]
            .iter()
            .any(|k| raw::is_key(&f.key, k))
        {
            mentions_diary(&value)
        } else if raw::is_key(&f.key, "diaryJournal") {
            !value.is_null()
        } else if raw::is_key(&f.key, "mode") {
            value
                .as_str()
                .is_some_and(|m| m.eq_ignore_ascii_case("cowork"))
        } else {
            false
        }
    })
}

/// An API client's `webChip: false` with no `webMode` is Off. From the older web client that pair is a default and not a
/// choice (`web_need::web_choice`), but no browser holds a service token: an n8n workflow sends it to mean no web.
/// `Some`: the body with `webMode: "off"` added, its other bytes as sent.
fn service_web_off(bytes: &[u8]) -> Option<Vec<u8>> {
    let body = js_json::wtf16::parse(&String::from_utf8_lossy(bytes))
        .ok()
        .filter(JValue::is_object)?;
    let chosen = matches!(body.get("webMode").as_str(), Some("on" | "off" | "auto"));
    if chosen || body.get("webChip").as_bool() != Some(false) {
        return None;
    }
    // The object's closing brace: only whitespace may follow it in a body that parsed. A repeated key's last value wins.
    let end = bytes.iter().rposition(|b| *b == b'}')?;
    let (head, brace) = bytes.split_at_checked(end)?;
    Some([head, br#","webMode":"off""#, brace].concat())
}

/// Core rust-chat-turn.cjs `SERVICE_HEADER`: set by this front, and only on a relayed turn of a service token.
/// Core then offers that turn no Diary tool whatever the account's own Diary setting says (the identity this
/// front authenticated has the Diary off; core reads the account's row). A client's copy is always removed.
pub const SERVICE_HEADER: &str = "x-noevia-chat-service";

/// How long a service token's chat body may take to arrive.
const SERVICE_BODY_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// A service token's turn, before it is served (even by the in-process executor): its own gate, then the
/// body, which must not ask for the Diary. The body is handed on unchanged but for [`service_web_off`].
async fn service_precheck(
    app: &Arc<App>,
    req: Request<Body>,
    path: &str,
) -> Result<Request<Body>, Box<Response<Body>>> {
    let (mut parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    if server_auth::request::service_bearer_token(&creds).is_none() {
        return Ok(Request::from_parts(parts, body));
    }
    let (layer, gate_path, now) = (
        Arc::clone(&app.identity),
        path.to_string(),
        identity::now_ms(),
    );
    match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now)).await {
        Ok(Ok(_)) => {}
        Ok(Err(rejection)) => return Err(Box::new(rejection.into_response())),
        Err(_) => return Err(Box::new(identity::Rejection::Unavailable.into_response())),
    }
    // The same size cap as the ordinary chat read below, and a stalled upload does not hold this task: the body
    // must arrive within SERVICE_BODY_WAIT.
    let read = match tokio::time::timeout(
        SERVICE_BODY_WAIT,
        crate::account_routes::read_body(body, STORED_HISTORY_BYTES as usize),
    )
    .await
    {
        Ok(read) => read,
        Err(_) => {
            return Err(Box::new(reply::error(
                StatusCode::REQUEST_TIMEOUT,
                "the request body did not arrive in time",
                true,
            )))
        }
    };
    let bytes = match read {
        Ok(b) if !b.over => b.bytes,
        failed => {
            return Err(Box::new(match chat_edge::unread(failed.is_ok()) {
                chat_edge::Verdict::Refuse(status, text) => reply::json_text(status, text, true),
                _ => unavailable(),
            }))
        }
    };
    if service_chat_refused(&bytes) {
        return Err(Box::new(identity::forbidden()));
    }
    let Some(off) = service_web_off(&bytes) else {
        return Ok(Request::from_parts(parts, Body::from(bytes)));
    };
    parts.headers.remove(header::TRANSFER_ENCODING);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(off.len()));
    Ok(Request::from_parts(parts, Body::from(off)))
}

/// One POST to exactly [`PATH`] (WHATWG pathname `path`).
pub async fn serve(app: &Arc<App>, conn: Conn, req: Request<Body>, path: String) -> Response<Body> {
    let req = match service_precheck(app, req, &path).await {
        Ok(req) => req,
        Err(answer) => return *answer,
    };
    // An assembled native backend has no Node to relay to: its own executor answers, as before.
    // Still enforce fail-closed constitution verification before forwarding.
    if app.proxy.is_in_process() {
        if let Some(data_dir) = app.config.data_dir.as_deref() {
            if let Err(e) = crate::constitution_routes::load_active_verified_async(
                data_dir.join("constitution"),
            )
            .await
            {
                eprintln!("[constitution] refusing in-process chat turn: {}", e.code());
                return crate::constitution_routes::load_error_response(e);
            }
        }
        return app.proxy.forward(conn.peer, req).await;
    }
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let (gate_creds, gate_path) = (creds.clone(), path.clone());
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gated =
        tokio::task::spawn_blocking(move || layer.gate_blocking(&gate_creds, &gate_path, now))
            .await;
    let authn = match gated {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    // R3-1: Refuse external-capable /api/chat dispatch across EVERY credential of a Diary-tainted
    // tenant (browser sessions, `nva_` device tokens, legacy tokens; `nvs_` already blocked upfront).
    if crate::hermes_diary_bridge::diary_egress_tainted_for_ctx(app, &authn.user.id).await {
        return crate::hermes_diary_bridge::diary_tainted_refused_response();
    }
    // noevia-rs#1034: a native turn whose client named it runs on a task of its own from here, so a client that
    // leaves before the answer (a reload while the turn is admitted and prepared) does not drop it. Its Stop is
    // a request of its own (chat_detach.rs).
    let outlives = crate::chat_detach::asked(&parts.headers)
        && crate::chat_detach::turn_id(&parts.headers).is_some()
        && crate::chat_native::wanted(app, &authn.user.id);
    let rest = turn(Arc::clone(app), conn, parts, body, creds, path, authn, now);
    if outlives {
        crate::chat_detach::keep_running(rest)
            .await
            .unwrap_or_else(unavailable)
    } else {
        rest.await
    }
}

/// [`serve`] once the request is authenticated.
#[allow(clippy::too_many_arguments)]
async fn turn(
    app: Arc<App>,
    conn: Conn,
    mut parts: axum::http::request::Parts,
    body: Body,
    creds: server_auth::Creds,
    path: String,
    authn: server_auth::Identity,
    now: i64,
) -> Response<Body> {
    let app = &app;
    // Fail closed on constitution HASH_MISMATCH / corrupt index before acquiring an inference
    // lease, burning rate-limit quota, or relaying to cowork / legacy Node / model execution.
    // Reuse the verified snapshot across both native-prepare and Core hand-off paths (no double read).
    let verified_constitution = match app.config.data_dir.as_deref() {
        Some(data_dir) => match crate::constitution_routes::load_active_verified_async(
            data_dir.join("constitution"),
        )
        .await
        {
            Ok(c) => c.map(Arc::new),
            Err(e) => {
                eprintln!("[constitution] refusing chat turn: {}", e.code());
                return crate::constitution_routes::load_error_response(e);
            }
        },
        None => None,
    };
    // Node's inference gate first: a call is counted only once the gate let it in.
    let lease = match chat_admission::admit(app, chat_admission::Gate::Chat).await {
        Ok(lease) => lease,
        Err(answer) => return *answer,
    };
    // The edge (chat_edge.rs), in routes/chat.cjs's order, the gate held: the budget before the body.
    let Some(charged) = chat_edge::charge_counted(app, &authn.user.id) else {
        return unavailable();
    };
    if charged.limited {
        return reply::error(
            StatusCode::TOO_MANY_REQUESTS,
            chat_edge::CHAT_TOO_MANY,
            true,
        );
    }
    // Review P2 (S5–S9): every await under the lease watches for its loss, the client's body
    // included: a stalled upload must not keep a lost lease's request (and its body) alive.
    let reading = crate::account_routes::read_body(body, STORED_HISTORY_BYTES as usize);
    let Some(read) = chat_admission::until_lost(&lease, reading).await else {
        return chat_admission::lost_answer(chat_admission::Gate::Chat);
    };
    let bytes = match read {
        Ok(b) if !b.over => b.bytes,
        failed => match chat_edge::unread(failed.is_ok()) {
            chat_edge::Verdict::Refuse(status, text) => {
                return reply::json_text(status, text, true)
            }
            _ => return unavailable(),
        },
    };
    let account = chat_edge::Account {
        admin: authn.user.role == server_auth::Role::Admin,
        diary: authn.user.diary_enabled,
    };
    // The harness flag is read only for a Cowork request that got that far. `harness` is what was
    // read (`None`: unread, or unreadable).
    let (verdict, harness) = match chat_edge::check(&bytes, account, || None) {
        chat_edge::Verdict::Cowork => {
            let a = Arc::clone(app);
            let reading = tokio::task::spawn_blocking(move || chat_edge::harness_blocking(&a));
            let Some(harness) = chat_admission::until_lost(&lease, reading).await else {
                return chat_admission::lost_answer(chat_admission::Gate::Chat);
            };
            let harness = harness.ok().flatten();
            (chat_edge::check(&bytes, account, || harness), harness)
        }
        other => (other, None),
    };
    let target = match verdict {
        chat_edge::Verdict::Turn => TURN_PATH,
        chat_edge::Verdict::Cowork => chat_edge::COWORK_PATH,
        chat_edge::Verdict::Refuse(status, text) => return reply::json_text(status, text, true),
    };
    // Per-chat model choice (`perChatModel`, chat_model.rs): a turn's `routing` / `model` are checked
    // here, before any path answers, so an invalid one is a 400 whoever would have prepared the turn.
    // Off, the fields are not read at all.
    if target == TURN_PATH && app.config.per_chat_model {
        if let Err(chat_model::Invalid) = chat_model::from_bytes(&bytes) {
            return chat_model::invalid_response();
        }
    }
    let turn_lane = if target == chat_edge::COWORK_PATH {
        crate::turn_log::TurnLane::Cowork
    } else {
        crate::turn_log::TurnLane::Chat
    };
    // Never seed `model` from unvalidated client request fields; wait for the resolved
    // server/upstream event (`meta` / `telemetry` / `usage` / `done`).
    let turn_guard = app.turn_log.start(
        turn_lane,
        crate::turn_log::PromptBucket::from_request_bytes(bytes.len()),
        None,
    );
    // Track R7 leftover (council p1, noevia#2671): with core saying the front owns Code, the Cowork
    // start is the front's own Code service's (code_routes.rs `cowork`); otherwise it goes to Core,
    // which refuses it (409) since it runs no Code tasks.
    //
    // Only a start whose harness flag was read as on (noevia#2675 item 2): when the setting could
    // not be read, chat_edge.rs let the start through without its project check, leaving the
    // decision to Core, whose own checks answer it (409 outside a project or with the harness off,
    // as routes/chat.cjs `coworkRefusal`); the front must not start a harness it could not see on,
    // nor answer an empty project id with its 404.
    //
    // The start runs to its end under the gate, unwatched (noevia#2675 item 1, a named difference
    // in code_routes.rs `cowork`): a task it made must not be answered as lost, and a client that
    // leaves drops this future (and so the gate's lease) while the blocking start finishes on its
    // own. Then the gate is given back at once, before the answer: the task holds its own lease.
    // Node-free boot (`NOEVIA_FRONT_ONLY=1`, sbstndalton/noevia#3307): with no Node process to
    // run `workspace.get` on a new account's first request, create `users/<uuid>` here (with the
    // legacy-claim and concurrent-deletion fence in `project_routes::ensure_account`) before
    // native Cowork or native chat prepare runs.
    if app.config.front_only {
        if let Some(data_dir) = app.config.data_dir.as_deref() {
            // sbstndalton/noevia#3311: avoid blocking `Path::is_dir()` on the Tokio async worker.
            let missing = match server_projects::store::user_dir(data_dir, &authn.user.id) {
                Ok(dir) => {
                    let checking = async move {
                        tokio::fs::metadata(&dir)
                            .await
                            .is_ok_and(|meta| meta.is_dir())
                    };
                    let Some(exists) = chat_admission::until_lost(&lease, checking).await else {
                        turn_guard.finish(crate::turn_log::TurnOutcome::Error);
                        return chat_admission::lost_answer(chat_admission::Gate::Chat);
                    };
                    !exists
                }
                Err(_) => false,
            };
            if missing {
                let ensuring = crate::project_routes::ensure_account(
                    app,
                    data_dir,
                    &creds,
                    &path,
                    now,
                    &authn.user.id,
                    authn.account_role == server_auth::Role::Admin,
                );
                let Some(ensured) = chat_admission::until_lost(&lease, ensuring).await else {
                    turn_guard.finish(crate::turn_log::TurnOutcome::Error);
                    return chat_admission::lost_answer(chat_admission::Gate::Chat);
                };
                if let Err(answer) = ensured {
                    turn_guard.finish(crate::turn_log::TurnOutcome::from_status(answer.status()));
                    return *answer;
                }
            }
        }
    }
    if front_cowork(target, harness) {
        if let Some(answer) = crate::code_routes::cowork(app, &authn, &bytes).await {
            turn_guard.finish(crate::turn_log::TurnOutcome::from_status(answer.status()));
            lease.release().await;
            return answer;
        }
    }
    // Track R8: an account the native executor runs (chat_native.rs; NOEVIA_CHAT_EXECUTOR, off by default).
    let native = target == TURN_PATH && crate::chat_native::wanted(app, &authn.user.id);
    // noevia-rs#918: a native turn whose client asked for it outlives the client (chat_detach.rs); the header is
    // the front's to read, never relayed.
    // A turn that asked and is not detached (no `chatId`, or an account core runs) says so in its stream.
    let asked = target == TURN_PATH && crate::chat_detach::asked(&parts.headers);
    let named = crate::chat_detach::turn_id(&parts.headers);
    let detach = (native && asked)
        .then(|| crate::chat_detach::Detach::start_named(&authn.user.id, &bytes, named))
        .flatten();
    parts.headers.remove(crate::chat_detach::HEADER);
    parts.headers.remove(crate::chat_detach::TURN_HEADER);
    // Port worker 6: native chat turn preparation (NOEVIA_RUST_CHAT_PREPARE=1, strict opt-in).
    // Covered turns prepare and run entirely in the Rust front without calling Node; uncovered
    // turns return Defer and fall through cleanly to Core's `/internal/chat/turn`.
    if !native && target == TURN_PATH && app.config.chat_prepare_native {
        eprintln!(
            "{}",
            crate::chat_prepare_native::deferred_line(crate::chat_prepare_native::NOT_EXECUTOR)
        );
        log_chat_path(
            app,
            &path_entry(Some(crate::chat_prepare_native::NOT_EXECUTOR)),
        );
    }
    if native && app.config.chat_prepare_native {
        let preparing = crate::chat_prepare_native::try_serve_with_constitution(
            app,
            &authn,
            &bytes,
            detach.clone(),
            verified_constitution.clone(),
        );
        let preparing = crate::chat_detach::unless_stopped(detach.as_ref(), preparing);
        let Some(outcome) = chat_admission::until_lost(&lease, preparing).await else {
            turn_guard.finish(crate::turn_log::TurnOutcome::Error);
            return chat_admission::lost_answer(chat_admission::Gate::Chat);
        };
        let Some(outcome) = outcome else {
            turn_guard.finish(crate::turn_log::TurnOutcome::Cancelled);
            return stopped();
        };
        // noevia-rs#681: one secret-free line per turn, the live proof of native vs deferred.
        eprintln!("{}", outcome.log_line());
        // L38 F8: the same fact in the decision log, so the share of turns still served by Core can be counted.
        log_chat_path(
            app,
            &path_entry(match &outcome {
                crate::chat_prepare_native::Outcome::Response(_) => None,
                crate::chat_prepare_native::Outcome::Defer(reason) => Some(*reason),
            }),
        );
        if let crate::chat_prepare_native::Outcome::Response(res) = outcome {
            return if chat_wire::is_ndjson(res.headers()) {
                let res = not_kept(res, asked, detach.as_ref());
                let Some((stream, signals)) = chat_admission::until_lost(
                    &lease,
                    chat_wire::stream_with_signals_and_turn_log(
                        res,
                        detach.is_none(),
                        Some(turn_guard),
                    ),
                )
                .await
                else {
                    return chat_admission::lost_answer(chat_admission::Gate::Chat);
                };
                let done = Arc::clone(&signals.completed);
                detached(
                    chat_admission::hold_until_end(
                        stream,
                        lease,
                        chat_admission::OnLoss::FrameUnless(FAILED_FRAME, signals.completed),
                    ),
                    detach,
                    done,
                    signals.errored,
                )
            } else {
                turn_guard.finish(crate::turn_log::TurnOutcome::from_status(res.status()));
                chat_admission::hold_until_end(res, lease, chat_admission::OnLoss::Abort)
            };
        }
    }
    // Legacy relay to Core (`/internal/chat/turn` or `/internal/chat/cowork`, sbstndalton/noevia#3307):
    // a front started without Node (`NOEVIA_FRONT_ONLY=1`) never relays to Node, and a paired front
    // never relays without its per-start loopback secret (`NOEVIA_PROJECT_STORE_TOKEN`), the
    // authenticated user header, and the admission lease header. Checking here lets native paths
    // (`chat_admission`, `chat_edge`, `code_routes::cowork`, `chat_prepare_native`) serve in
    // Node-free boot without needing `NOEVIA_PROJECT_STORE_TOKEN`, while still failing closed 502
    // whenever a turn defers to Node.
    // A turn that goes to Node carries the chat's choice with it: the body already holds `routing` /
    // `model`, and the choice header below tells Node to read them (chat_model.rs). The one choice refused
    // here is a model not provably served that core's routing mode could send to a cloud model (noevia#3556).
    if app.config.front_only {
        // sbstndalton/noevia#3310: do not burn the user's chat allowance when the turn 502s.
        chat_edge::refund(app, &authn.user.id, charged.window);
        turn_guard.finish(crate::turn_log::TurnOutcome::Error);
        return unavailable();
    }
    if target == TURN_PATH {
        if let Some(held) = crate::chat_prepare_native::held_pick(app, &authn.user.id, &bytes).await
        {
            // Nothing was sent, so it takes nothing from the chat allowance (noevia#4688).
            chat_edge::refund(app, &authn.user.id, charged.window);
            turn_guard.finish(crate::turn_log::TurnOutcome::Error);
            lease.release().await;
            return chat_model::held_response(held);
        }
        // A57: a subscription's model that is not one of the account's is refused here, as an unknown model of this box
        // is. A sign-in answers its owner's own browser only; core refuses every other caller.
        if app.config.per_chat_model && crate::provider_routes::is_browser(&authn.credential) {
            if let Some((row, model)) = crate::chat_prepare_native::relayed_cli_pick(&bytes) {
                let refused =
                    crate::cli_provider_routes::refused_pick(app, &authn.user.id, &row, &model)
                        .await;
                if let Some(res) = refused {
                    chat_edge::refund(app, &authn.user.id, charged.window);
                    turn_guard.finish(crate::turn_log::TurnOutcome::Error);
                    lease.release().await;
                    return res;
                }
            }
        }
    }
    let token = app.config.research.front_token().and_then(sensitive);
    let (Some(token), Some(user), Some(lease_id)) = (
        token,
        sensitive(&authn.user.id),
        chat_admission::header_value(&lease),
    ) else {
        // sbstndalton/noevia#3310: do not burn the user's chat allowance when the relay cannot run.
        chat_edge::refund(app, &authn.user.id, charged.window);
        turn_guard.finish(crate::turn_log::TurnOutcome::Error);
        return unavailable();
    };
    // Track R8 P7a: the request body again (shared, not copied), for the native preparation in
    // shadow (logs only).
    let bytes = bytes::Bytes::from(bytes);
    // noevia-rs#963 (privacy): core reads no Web chip, so a turn whose chip is OFF is marked here, before it
    // is relayed, and its account's web egress tool calls (which all come back through this front) are
    // refused until the turn's answer is done (web_chip_turns.rs).
    // noevia-rs#983: the results this turn may mark public are of the tool runs it makes from here on.
    let relayed = crate::web_chip_turns::begin(&authn.user.id);
    // The account's saved Web search opt-out and its Diary add-on, which the mark's web rule reads (L38 F8).
    let web_blocked = {
        let web_tools = crate::web_chip_turns::web_search_tools();
        !web_tools.is_empty()
            && web_tools.iter().all(|tool| {
                crate::connector_routes::mode_of(app, &authn.user.id, tool, false) == "block"
            })
    };
    let facts = crate::web_chip_turns::Facts {
        user_off: app
            .config
            .data_dir
            .as_deref()
            .and_then(|d| server_projects::store::user_dir(d, &authn.user.id).ok())
            .is_some_and(|dir| {
                server_account::tool_prefs(&dir)
                    .off
                    .iter()
                    .any(|id| id == chat_prepare::tools_mode::WEB_SEARCH_BOX)
            }),
        diary_enabled: authn.user.diary_enabled && !authn.is_service(),
        web_blocked,
    };
    let web_off = (target == TURN_PATH)
        .then(|| crate::web_chip_turns::mark_with(&authn.user.id, &bytes, facts))
        .flatten();
    // Without the front's tool calls core runs every call itself, unguarded: a `webChip: false` turn is not
    // relayed (fail closed), and an older client's turn (no chip) goes with a loud line.
    let web_off = match web_off {
        Some(m) if !crate::web_chip_turns::enforced(app) => {
            eprintln!(
                "noevia-server: ERROR: a chat turn with Web search off reached the relay to core, but NOEVIA_RUST_MCP_CALLS is not 1, so core's web calls cannot be refused (noevia-rs#963); {}",
                if m.chip_off() { "the turn is refused" } else { "relayed unguarded (automatic web off)" }
            );
            if m.chip_off() {
                m.end();
                turn_guard.finish(crate::turn_log::TurnOutcome::Error);
                return crate::web_chip_turns::unenforceable();
            }
            Some(m)
        }
        other => other,
    };
    let shadow =
        (native && crate::chat_prepare_shadow::wanted(app, &authn.user.id)).then(|| bytes.clone());
    crate::chat_native::strip_client_header(&mut parts.headers);
    parts.headers.remove(SERVICE_HEADER);
    parts.headers.remove(header::TRANSFER_ENCODING);
    set_choice_header(&mut parts.headers, target, app.config.per_chat_model);
    // The wire is the front's to ask for: a turn gets NDJSON (chat_wire.rs), anything else nothing.
    parts.headers.remove(chat_wire::WIRE_HEADER);
    // Only this front names a lease.
    parts.headers.remove(chat_admission::LEASE_HEADER);
    if target == TURN_PATH {
        parts.headers.insert(
            chat_wire::WIRE_HEADER,
            HeaderValue::from_static(chat_wire::WIRE),
        );
    }
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));
    let req = Request::from_parts(parts, Body::from(bytes));
    let mut extra = vec![
        (crate::project_store::TOKEN_HEADER, token),
        (USER_HEADER, user),
        (chat_admission::LEASE_HEADER, lease_id),
    ];
    if authn.is_service() {
        extra.push((SERVICE_HEADER, HeaderValue::from_static("1")));
    }
    // Review P2-1: a lease lost while Core works (Node ended it, or stopped hearing its renewals)
    // stops the call: Core no longer counts it, so maintenance may begin.
    // Track R8: the native executor's answer is core's NDJSON up to its hand-off, then the native turn's
    // own lines (chat_native.rs), so everything below (the wire, the lease) is the same for both.
    let relaying = async {
        if native {
            crate::chat_native::serve(
                app,
                authn.clone(),
                shadow,
                detach.clone(),
                verified_constitution.clone(),
                |handoff| async move {
                    let mut extra = extra.to_vec();
                    extra.extend(crate::chat_native::handoff_headers(
                        handoff,
                        app.config.chat_routed_local,
                        app.config.chat_providers,
                        app.config.chat_egress,
                    ));
                    app.proxy
                        .relay(conn.peer, req, target, &extra, RELAY_LIMIT)
                        .await
                },
            )
            .await
        } else {
            app.proxy
                .relay(conn.peer, req, target, &extra, RELAY_LIMIT)
                .await
        }
    };
    let relaying = crate::chat_detach::unless_stopped(detach.as_ref(), relaying);
    let Some(res) = chat_admission::until_lost(&lease, relaying).await else {
        turn_guard.finish(crate::turn_log::TurnOutcome::Error);
        return chat_admission::lost_answer(chat_admission::Gate::Chat);
    };
    let Some(res) = res else {
        turn_guard.finish(crate::turn_log::TurnOutcome::Cancelled);
        return stopped();
    };
    let Some(res) = res else {
        turn_guard.finish(crate::turn_log::TurnOutcome::Error);
        return unavailable();
    };
    let res = crate::web_chip_turns::hold(res, web_off, relayed);
    // Chat port S7 (chat_wire.rs): the turn's events come as NDJSON and the front writes the event
    // stream. A Core that writes its own event stream is not this front's pair: its answer is dropped
    // (which stops that turn) and the client gets the 502 of a Core that did not answer.
    // The lease is the call's one gate count until its answer has ended (chat_admission.rs).
    if chat_wire::is_ndjson(res.headers()) {
        let res = not_kept(res, asked, detach.as_ref());
        // The headers wait for Core's first event; a loss before it is the gate's 503.
        // #3627: detached turns keep the upstream wire alive until persistence finishes while
        // `chat_detach::drain_with_error` closes the client body right after the error frame.
        let close_on_error = detach.is_none();
        let first = crate::chat_detach::unless_stopped(
            detach.as_ref(),
            chat_wire::stream_with_signals_and_turn_log(res, close_on_error, Some(turn_guard)),
        );
        let Some(first) = chat_admission::until_lost(&lease, first).await else {
            return chat_admission::lost_answer(chat_admission::Gate::Chat);
        };
        let Some((stream, signals)) = first else {
            return stopped();
        };
        let done = Arc::clone(&signals.completed);
        let errored = Arc::clone(&signals.errored);
        // #2494: a loss after the turn's `done` ends the body cleanly, with no failure event.
        detached(
            chat_admission::hold_until_end(
                stream,
                lease,
                chat_admission::OnLoss::FrameUnless(FAILED_FRAME, signals.completed),
            ),
            detach,
            done,
            errored,
        )
    } else if chat_wire::is_event_stream(res.headers()) {
        turn_guard.finish(crate::turn_log::TurnOutcome::Error);
        unavailable()
    } else {
        turn_guard.finish(crate::turn_log::TurnOutcome::from_status(res.status()));
        chat_admission::hold_until_end(res, lease, chat_admission::OnLoss::Abort)
    }
}

/// A turn stopped before its answer began (noevia-rs#1034): its client has asked for that and is not waiting.
fn stopped() -> Response<Body> {
    reply::error(StatusCode::CONFLICT, "The turn was stopped.", true)
}

/// A detached turn's event stream, read to its end whatever its client does (chat_detach.rs, noevia-rs#918).
/// `completed`: chat_wire.rs's, set once the turn's `done` went out.
fn detached(
    res: Response<Body>,
    detach: Option<Arc<crate::chat_detach::Detach>>,
    completed: Arc<std::sync::atomic::AtomicBool>,
    errored: Arc<std::sync::atomic::AtomicBool>,
) -> Response<Body> {
    match detach {
        Some(d) => crate::chat_detach::drain_with_error(res, d, completed, errored),
        None => res,
    }
}

/// A turn's NDJSON answer when it asked to be detached and is not (noevia-rs#918 review M1): its first line says
/// `{"type":"detach","kept":false}`, so the client keeps saving the reply itself.
fn not_kept(
    res: Response<Body>,
    asked: bool,
    detach: Option<&Arc<crate::chat_detach::Detach>>,
) -> Response<Body> {
    if asked && detach.is_none() {
        crate::chat_detach::not_kept(res)
    } else {
        res
    }
}

/// Only this front tells Node to honour a model choice (chat_model.rs): a client's copy is always
/// removed, on the turn relay and the Cowork relay alike and whatever the switch, and a turn (not a
/// Cowork start) carries the header only with the switch on. Off, Node reads no choice, as before.
fn set_choice_header(headers: &mut axum::http::HeaderMap, target: &str, per_chat_model: bool) {
    headers.remove(chat_model::CHOICE_HEADER);
    if target == TURN_PATH && per_chat_model {
        headers.insert(
            chat_model::CHOICE_HEADER,
            HeaderValue::from_static(chat_model::CHOICE_HEADER_VALUE),
        );
    }
}

/// L38 F8: the text-free decision-log entry for which path served a turn. `None` is a turn the front served
/// itself (`chat-path` `{path:"rust"}`); a reason is a turn handed to Core, which then writes its own
/// `chat-path` `{path:"node"}` when it starts the turn. No message text, ids or model names go in.
fn path_entry(deferred: Option<&str>) -> JValue {
    match deferred {
        None => JValue::Obj(vec![("path".to_string(), JValue::Str("rust".to_string()))]),
        Some(reason) => JValue::Obj(vec![
            ("path".to_string(), JValue::Str("deferred".to_string())),
            ("reason".to_string(), JValue::Str(reason.to_string())),
        ]),
    }
}

fn log_chat_path(app: &App, entry: &JValue) {
    if let Some(dir) = app.config.data_dir.as_deref() {
        crate::chat_framing_native::decision_log(dir, "chat-path", entry);
    }
}

/// Whether a Cowork start may be the front's own (noevia#2675 item 2): only a start to Cowork whose
/// harness flag was read as on. An unread flag (`None`) or an off one leaves the start to Core.
fn front_cowork(target: &str, harness: Option<bool>) -> bool {
    target == chat_edge::COWORK_PATH && harness == Some(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod front_cowork_tests {
    use super::*;

    #[test]
    fn the_path_entry_names_the_path_and_a_deferral_reason_and_nothing_else() {
        assert_eq!(
            js_json::stringify(&path_entry(None)).unwrap(),
            r#"{"path":"rust"}"#
        );
        assert_eq!(
            js_json::stringify(&path_entry(Some("write-tools"))).unwrap(),
            r#"{"path":"deferred","reason":"write-tools"}"#
        );
    }

    #[test]
    fn only_a_cowork_start_with_the_harness_read_as_on_is_the_fronts() {
        assert!(front_cowork(chat_edge::COWORK_PATH, Some(true)));
        // noevia#2825 item 1: the unread setting goes to Core, as an off one does.
        assert!(!front_cowork(chat_edge::COWORK_PATH, None));
        assert!(!front_cowork(chat_edge::COWORK_PATH, Some(false)));
        assert!(!front_cowork(TURN_PATH, Some(true)));
    }

    #[test]
    fn the_choice_header_is_the_fronts_alone() {
        for target in [TURN_PATH, chat_edge::COWORK_PATH] {
            for switch in [true, false] {
                for client in [None, Some("1"), Some("spoof")] {
                    let mut headers = axum::http::HeaderMap::new();
                    if let Some(v) = client {
                        headers.insert(chat_model::CHOICE_HEADER, HeaderValue::from_static(v));
                    }
                    set_choice_header(&mut headers, target, switch);
                    let sent = headers
                        .get(chat_model::CHOICE_HEADER)
                        .map(|v| v.to_str().unwrap());
                    // Set only on a turn, only with the switch on; a client's copy never survives.
                    let expect = (target == TURN_PATH && switch).then_some("1");
                    assert_eq!(sent, expect, "{target} switch {switch} client {client:?}");
                    assert_eq!(
                        headers.get_all(chat_model::CHOICE_HEADER).iter().count(),
                        usize::from(expect.is_some())
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod service_web_off_tests {
    use super::service_web_off;

    fn rewritten(body: &str) -> Option<String> {
        service_web_off(body.as_bytes()).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn only_a_chip_false_with_no_choice_is_made_off() {
        assert_eq!(
            rewritten(r#"{"message":"q","webChip":false}"#).unwrap(),
            r#"{"message":"q","webChip":false,"webMode":"off"}"#
        );
        // Whitespace after the object stays; a value that is no choice is overridden (the last key wins).
        let junk = rewritten("{\"webChip\":false,\"webMode\":\"x\"}\n").unwrap();
        assert!(junk.ends_with(",\"webMode\":\"off\"}\n"), "{junk}");
        let read = js_json::wtf16::parse(&junk).unwrap();
        assert_eq!(read.get("webMode").as_str(), Some("off"));
        for kept in [
            r#"{"webChip":false,"webMode":"auto"}"#,
            r#"{"webChip":false,"webMode":"on"}"#,
            r#"{"webChip":false,"webMode":"off"}"#,
            r#"{"webChip":true}"#,
            r#"{"message":"q"}"#,
            r#"{"webChip":false,"webChip":true}"#,
            r#"[{"webChip":false}]"#,
            r#"{"webChip":false"#,
        ] {
            assert_eq!(rewritten(kept), None, "{kept}");
        }
    }
}
