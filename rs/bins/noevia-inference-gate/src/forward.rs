//! Forwarding to the router: classification, admission, the bounded body read, and the response
//! body that keeps a generation counted in flight until it ends.

use crate::respond;
use crate::{
    admit_request, hold_from_headers, lease_from_headers, log, max_wait_from_headers, wait_left,
    Gate, InflightGuard,
};
use axum::body::Body;
use axum::extract::Request;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, Method, StatusCode};
use axum::response::Response;
use bytes::{Bytes, BytesMut};
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use inference_admission::{classify, Class, Refusal, UnloadOutcome};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::OwnedSemaphorePermit;

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Headers addressed to the gate itself; never forwarded.
const GATE_HEADERS: &[&str] = &[
    "x-noevia-lease",
    "x-noevia-maintenance",
    "x-noevia-max-wait-ms",
    "x-noevia-client",
    "x-noevia-gate-admin",
    "x-noevia-class",
    "x-noevia-class-token",
    "x-noevia-ticket",
    "x-noevia-wake-token",
];

/// Crate-internal request extension set only by [`crate::clear_kept`] so its privacy-hygiene
/// unload-and-reload cycle continues working when `INFERENCE_GATE_PINNED_MODEL` is enabled.
/// External HTTP callers can never supply Axum request extensions.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InternalClearKeptUnload;

enum Outgoing {
    Buffered(Bytes),
    /// GET, HEAD and DELETE: the gate reads no body of theirs, so it sends none.
    Empty,
}

pub(crate) async fn proxy(gate: Arc<Gate>, request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().map(str::to_owned);
    if !inference_admission::classify::valid_path(&path) {
        return refuse(&gate, &parts, Refusal::InvalidPath);
    }
    if !inference_admission::classify::allowed_method_path(parts.method.as_str(), &path) {
        return refuse(&gate, &parts, Refusal::PathNotAllowed);
    }
    // noevia#4178: in strict mode, reject unauthenticated POST/DELETE and download endpoints
    // before buffering any request body so unauthenticated callers cannot consume gate buffers.
    // Downloads and deletion require the admin token in strict mode.
    if gate.cfg.require_token {
        let admin_only = (matches!(parts.method, Method::POST | Method::DELETE)
            && path == "/models")
            || path == "/models/sse";
        if admin_only {
            if !gate.admin(&parts.headers) {
                return refuse(&gate, &parts, Refusal::TokenRequired);
            }
        } else if matches!(parts.method, Method::POST | Method::DELETE)
            && !gate.has_valid_token(&parts.headers)
        {
            return refuse(&gate, &parts, Refusal::TokenRequired);
        }
    }
    let buffered = matches!(parts.method, Method::POST | Method::PUT | Method::PATCH);
    let (outgoing, permit) = if buffered {
        match read_body(&gate, body, &parts.headers).await {
            Ok((bytes, permit)) => (Outgoing::Buffered(bytes), permit),
            Err(refusal) => return refuse(&gate, &parts, refusal),
        }
    } else {
        drop(body);
        (Outgoing::Empty, None)
    };
    let body_bytes = match &outgoing {
        Outgoing::Buffered(bytes) => Some(bytes.as_ref()),
        Outgoing::Empty => None,
    };
    let body_kib = body_bytes.map_or(0, |b| b.len().div_ceil(gate.buffer_unit));
    let class = classify(parts.method.as_str(), &path, query.as_deref(), body_bytes);
    if let Class::Invalid(refusal) = class {
        return refuse(&gate, &parts, refusal);
    }
    if gate.cfg.require_token {
        let authorized = match &class {
            Class::Download { .. } | Class::Unload { delete: true, .. } => {
                gate.admin(&parts.headers)
            }
            Class::Model { .. }
            | Class::Resume { .. }
            | Class::Stop { .. }
            | Class::Unload { .. }
            | Class::Reload => gate.has_valid_token(&parts.headers),
            Class::Passthrough | Class::Invalid(_) => true,
        };
        if !authorized {
            return refuse(&gate, &parts, Refusal::TokenRequired);
        }
    }
    // The maintenance hold the request carries (its holder's work), checked for every class that
    // the hold affects.
    let by_hold = match &class {
        Class::Model { .. } | Class::Unload { .. } | Class::Reload => {
            match hold_from_headers(&gate, &parts.headers) {
                Ok(by_hold) => by_hold,
                Err(refusal) => return refuse(&gate, &parts, refusal),
            }
        }
        _ => None,
    };
    match class {
        Class::Invalid(refusal) => refuse(&gate, &parts, refusal),
        Class::Passthrough => {
            if path == "/props" {
                if let Some(alias) = gate.cfg.active_model_alias.as_deref() {
                    let named = format!("model={alias}");
                    if query
                        .as_deref()
                        .is_some_and(|q| q.split('&').any(|p| p == named))
                        && is_active_alias(&gate, alias).await
                    {
                        let active = match active_chat_model(&gate, &parts) {
                            Ok(active) => active,
                            Err(response) => return *response,
                        };
                        parts.uri = with_model_param(&parts.uri, &named, &active);
                    }
                }
            }
            let outgoing = if gate.cfg.lane_slot_affinity {
                match sanitize_outgoing_json(outgoing) {
                    Ok(o) => o,
                    Err(_) => return refuse(&gate, &parts, Refusal::InvalidJson),
                }
            } else {
                outgoing
            };
            send(&gate, &parts, outgoing, None, None, None, permit).await
        }
        Class::Download { model } => {
            // Rebuild a canonical `{"model":...}` body so no extra fields can ever reach the router.
            let Ok(canonical) = serde_json::to_vec(&serde_json::json!({ "model": model })) else {
                return refuse(&gate, &parts, Refusal::InvalidJson);
            };
            send(
                &gate,
                &parts,
                Outgoing::Buffered(Bytes::from(canonical)),
                None,
                None,
                None,
                permit,
            )
            .await
        }
        Class::Model {
            mut model,
            mut autoload,
            ..
        } => {
            let mut outgoing = outgoing;
            // The active-model alias never loads a model: with none loaded it is a refusal.
            // - A person's request queues like one that names the model, and gets its model when it
            //   is admitted (`following`: whether it may wake a sleeping one, a chat only).
            // - Any other request is resolved here, before leases, lanes and admission, so all of
            //   them see the real model. It is refused, not queued, while the engine is busy.
            let mut following: Option<bool> = None;
            let mut alias_rerouted: Option<(String, String)> = None;
            let is_alias = matches!(path.as_str(), "/v1/chat/completions" | "/tokenize")
                && is_active_alias(&gate, &model).await;
            if is_alias && is_owner_without_lease(&gate, &parts.headers) {
                following = Some(autoload && path == "/v1/chat/completions");
            } else if is_alias {
                let active = match active_chat_model(&gate, &parts) {
                    Ok(active) => active,
                    Err(response) => return *response,
                };
                let Ok(rewritten) = rewrite_body_model(outgoing, &active) else {
                    return refuse(&gate, &parts, Refusal::InvalidJson);
                };
                outgoing = rewritten;
                alias_rerouted = Some((model.clone(), active.clone()));
                model = active;
                autoload = false;
                parts.uri = with_autoload_false(&parts.uri);
            }
            let lease = match lease_from_headers(&gate, &parts.headers) {
                Ok(lease) => lease,
                Err(refusal) => return refuse(&gate, &parts, refusal),
            };
            let max_wait = match max_wait_from_headers(&gate, &parts.headers) {
                Ok(wait) => wait,
                Err(refusal) => return refuse(&gate, &parts, refusal),
            };
            // The checks before admission may read the listing: that counts toward the wait limit.
            let asked = tokio::time::Instant::now();
            let listing_limit = || Duration::from_millis(wait_left(max_wait, asked));
            let lane = crate::queue::lane_of_request(&gate, &parts.headers);
            let explicit_class = crate::queue::explicit_class_of(&parts.headers);
            // R2-H3: Validate any supplied X-Noevia-Lease BEFORE automated_no_load so an expired
            // interactive user lease returns 409 `lease_unknown` (allowing renewal) instead of
            // being misclassified as `Lane::Unproven` / `automated_load_denied`.
            let (lease_class, lease_lane) = if let Some(l) = lease {
                let check = gate.with(|inner, _| {
                    let canon_req = inner.sched.canon(&model);
                    match inner.sched.lease_model(l) {
                        None => Err(Refusal::LeaseUnknown),
                        Some(lm) if lm != canon_req => Err(Refusal::LeaseModelMismatch),
                        Some(_) => Ok((
                            inner.sched.lease_class(l),
                            inner.lane_by_lease.get(&l).copied(),
                        )),
                    }
                });
                match check {
                    Ok(info) => info,
                    Err(refusal) => return refuse(&gate, &parts, refusal),
                }
            } else {
                (None, None)
            };
            let effective_lane = if lane == crate::queue::Lane::Unproven {
                lease_lane.unwrap_or(lane)
            } else {
                lane
            };
            let mut meta = crate::queue::meta_for(&gate, &parts.headers, lane);
            // Asking for a load is no use of the model that is loaded: it waits for the owner like any other.
            meta.hold_exempt &= path != "/models/load";
            let (client, client_source) = crate::client_label_with_source(&parts.headers);
            if lane == crate::queue::Lane::HermesAgent {
                gate.emit_log(
                    "gate.request",
                    &[
                        ("lane", lane.label().into()),
                        ("model", model.as_str().into()),
                        ("class", meta.class.as_str().into()),
                    ],
                );
            }
            // Opt-in pinned brain protection (A97 G1): when INFERENCE_GATE_PINNED_MODEL is set,
            // refuse any chat/model request naming a DIFFERENT chat model BEFORE admission can
            // queue a switch or emit Action::Unload on the pinned brain. Requests for the pinned
            // model itself (from User, HermesAgent, etc.) and non-chat/exempt models proceed
            // completely unimpeded.
            if gate.cfg.admission.pinned_model.is_some() && following.is_none() {
                if gate.known_within(&model, listing_limit()).await.is_none() {
                    return refuse(&gate, &parts, Refusal::EngineUnavailable);
                }
                let blocked = gate.with(|inner, _| inner.sched.blocks_model_for_pinned(&model));
                if blocked {
                    return refuse(&gate, &parts, Refusal::PinnedModelProtected);
                }
            }
            // Binding owner rule: automated/background callers (non-user, non-Hermes, non-hold,
            // non-User-lease, plus any caller explicitly asking for `x-noevia-class: background`)
            // must never load a side model or evict the active GPU model.
            let automated_no_load = gate.cfg.automated_no_load
                && by_hold.is_none()
                && autoload
                && crate::queue::is_automated_no_load_caller(lane, explicit_class, lease_class);
            let mut forced_no_autoload = alias_rerouted.is_some();
            let mut rerouted: Option<(String, String)> = alias_rerouted;
            if automated_no_load {
                // Ensure the router listing has been observed before inspecting exemptions / active holder.
                if gate.known_within(&model, listing_limit()).await.is_none() {
                    return refuse(&gate, &parts, Refusal::EngineUnavailable);
                }
                let (is_exempt, canon_req, strictly_loaded, is_transitioning) =
                    gate.with(|inner, _| {
                        let canon = inner.sched.canon(&model);
                        let exempt = inner.sched.exempt(&canon);
                        let loaded = inner.sched.strictly_loaded_holder().map(str::to_owned);
                        let transitioning = inner.sched.is_transitioning();
                        (exempt, canon, loaded, transitioning)
                    });
                if !is_exempt {
                    let is_chat = path == "/v1/chat/completions";
                    let Some(active) = strictly_loaded else {
                        let refusal = if is_transitioning {
                            Refusal::EngineBusy
                        } else {
                            Refusal::AutomatedLoadDenied
                        };
                        gate.emit_log(
                            "gate.automated_load_denied",
                            &[
                                ("requested", model.as_str().into()),
                                ("lane", lane.label().into()),
                                ("class", meta.class.as_str().into()),
                                ("code", refusal.code().into()),
                            ],
                        );
                        return refuse(&gate, &parts, refusal);
                    };
                    if canon_req != active {
                        // H3: never rewrite non-chat paths (/v1/embeddings, /tokenize, /models/load).
                        if !is_chat {
                            gate.emit_log(
                                "gate.automated_load_denied",
                                &[
                                    ("requested", model.as_str().into()),
                                    ("lane", lane.label().into()),
                                    ("class", meta.class.as_str().into()),
                                    ("reason", "non_chat_path".into()),
                                ],
                            );
                            gate.count_refusal(Refusal::AutomatedLoadDenied);
                            emit_refused(&gate, &parts, Refusal::AutomatedLoadDenied);
                            return respond::refusal_with(
                                Refusal::AutomatedLoadDenied,
                                "Automated callers cannot reroute non-chat requests onto a different GPU model.",
                                false,
                                None,
                            );
                        }
                        // R2-H1: fail-closed capability verification (vision, tools, context size).
                        let req_needs = inspect_chat_request_needs(&outgoing);
                        let active_caps = gate.ensure_runtime_props(&active).await;
                        if let Some(mismatch) = check_capability_mismatch(&req_needs, &active_caps)
                        {
                            gate.emit_log(
                                "gate.automated_load_denied",
                                &[
                                    ("requested", model.as_str().into()),
                                    ("active", active.as_str().into()),
                                    ("lane", lane.label().into()),
                                    ("class", meta.class.as_str().into()),
                                    ("reason", mismatch.into()),
                                ],
                            );
                            gate.count_refusal(Refusal::AutomatedLoadDenied);
                            emit_refused(&gate, &parts, Refusal::AutomatedLoadDenied);
                            return respond::refusal_with(
                                Refusal::AutomatedLoadDenied,
                                "The active GPU model does not support the capabilities required by this request, and automated callers cannot switch models.",
                                false,
                                None,
                            );
                        }
                        let Ok(rewritten) = rewrite_body_model(outgoing, &active) else {
                            return refuse(&gate, &parts, Refusal::AutomatedLoadDenied);
                        };
                        outgoing = rewritten;
                        rerouted = Some((model.clone(), active.clone()));
                        model = active;
                    }
                    autoload = false;
                    forced_no_autoload = true;
                    // H5: explicitly pass autoload=false upstream so stale listing/sleep races
                    // can never trigger an upstream GPU load or wake.
                    parts.uri = with_autoload_false(&parts.uri);
                }
            }
            // Activate peer EOF/RST watching (when INFERENCE_GATE_EOF_WATCH_MS > 0) after request
            // body consumption and admission pre-checks, spanning WaitGuard, HoldWaiter, header
            // wait, 400 retry, and GuardedBody streaming.
            let mut eof_guard = parts
                .extensions
                .get::<crate::eof_watch::EofWatchHandle>()
                .map(crate::eof_watch::EofWatchHandle::enter);
            // Followed by its ticket, when it carries one and the live status is on.
            let is_chat = path == "/v1/chat/completions";
            let mut turn = gate
                .live
                .as_ref()
                .filter(|_| is_chat)
                .and_then(|live| live.turn(lane, &parts.headers, lease, false));
            match admit_request(
                &gate,
                &model,
                autoload,
                lease,
                wait_left(max_wait, asked),
                body_kib,
                by_hold,
                meta.clone(),
                effective_lane,
                &client,
                client_source,
                following,
                turn.as_ref(),
            )
            .await
            {
                Ok(Some(mut guard)) => {
                    if is_chat {
                        guard.begin_live(turn.take());
                    }
                    if by_hold.is_none() && goes_on_in_owner_hold(&gate, &meta, guard.model()) {
                        // The listing behind this can be some seconds old: the model may be gone.
                        parts.uri = with_autoload_false(&parts.uri);
                    }
                    if following.is_some() {
                        let active = guard.model().unwrap_or_default().to_owned();
                        let Ok(rewritten) = rewrite_body_model(outgoing, &active) else {
                            guard.mark_upstream_ended();
                            return refuse(&gate, &parts, Refusal::InvalidJson);
                        };
                        outgoing = rewritten;
                        // Never a load, also when the model stopped since. One that is asleep still
                        // wakes: the router counts it as running and passes the request on.
                        parts.uri = with_autoload_false(&parts.uri);
                        rerouted = Some((model.clone(), active.clone()));
                        model = active;
                    }
                    if let Some(wg) = eof_guard.take() {
                        guard.attach_eof_watch(wg);
                    }
                    if let Some((ref req_model, ref active_model)) = rerouted {
                        gate.emit_log(
                            "gate.automated_reroute",
                            &[
                                ("requested", req_model.as_str().into()),
                                ("routed_to", active_model.as_str().into()),
                                ("lane", lane.label().into()),
                                ("class", meta.class.as_str().into()),
                            ],
                        );
                    }
                    // A session request: the router maps its conversation id to the model and
                    // may keep generating for a resume after the client leaves.
                    if let Some(conv_id) = conversation_id(&parts.headers) {
                        if let Some(model) = guard.model().map(str::to_owned) {
                            gate.lock().sessions.remember(&conv_id, &model);
                        }
                        guard.set_session(conv_id);
                    }
                    if let (Some(live), Outgoing::Buffered(body)) = (guard.live(), &mut outgoing) {
                        let session = parts.headers.contains_key("x-conversation-id");
                        *body = live.ask(std::mem::take(body), session);
                    }
                    send_model_request(
                        &gate,
                        &parts,
                        &path,
                        &model,
                        lane,
                        rerouted,
                        outgoing,
                        Some(guard),
                        None,
                        permit,
                    )
                    .await
                }
                Ok(None) => {
                    // Fail closed: an automated request that reached Arrival::Pass (e.g. model
                    // unloaded mid-flight) must never forward to upstream.
                    if forced_no_autoload {
                        gate.emit_log(
                            "gate.automated_load_denied",
                            &[
                                ("requested", model.as_str().into()),
                                ("lane", lane.label().into()),
                                ("class", meta.class.as_str().into()),
                                ("reason", "arrival_pass".into()),
                            ],
                        );
                        if let Some(turn) = turn.take() {
                            turn.refused(Refusal::AutomatedLoadDenied);
                        }
                        return refuse(&gate, &parts, Refusal::AutomatedLoadDenied);
                    }
                    if let Some(turn) = &turn {
                        turn.sent();
                    }
                    let response = send_model_request(
                        &gate,
                        &parts,
                        &path,
                        &model,
                        lane,
                        rerouted,
                        outgoing,
                        None,
                        eof_guard.take(),
                        permit,
                    )
                    .await;
                    match turn.take() {
                        Some(turn) => turn.answered(response),
                        None => response,
                    }
                }
                Err(refusal) => {
                    if let Some(turn) = turn.take() {
                        turn.refused(refusal);
                    }
                    if refusal == Refusal::AutomatedLoadDenied && following.is_some() {
                        no_chat_model(&gate, &parts, false)
                    } else {
                        refuse(&gate, &parts, refusal)
                    }
                }
            }
        }
        Class::Resume { conv_id } => {
            // Counted on the session's model (the holder when the session is not known here),
            // so no switch unloads it while the resumed answer streams.
            let ticket = gate.with(|inner, _| {
                let model = conv_id
                    .as_deref()
                    .and_then(|c| inner.sessions.model(c))
                    .map(str::to_owned);
                inner.sched.attach(model.as_deref())
            });
            let lane = crate::queue::lane_of_request(&gate, &parts.headers);
            let (client, client_source) = crate::client_label_with_source(&parts.headers);
            let guard = ticket.map(|ticket| {
                let mut guard = InflightGuard::new(Arc::clone(&gate), ticket)
                    .with_lane(lane)
                    .with_client(client.clone(), client_source);
                if let Some(conv_id) = conv_id {
                    guard.set_resume_of(conv_id);
                }
                guard
            });
            send(&gate, &parts, outgoing, guard, None, None, permit).await
        }
        Class::Stop { conv_id } => {
            // The router cancels the session's generation. Its 2xx answer accepts the stop but
            // does not confirm that the generation has stopped (the cancel is asynchronous, and a
            // router in front of several children answers before the child has acted), so the
            // session keeps its slot until the router says the generation ended.
            match forward(&gate, &parts, outgoing, permit, gate.cfg.header_timeout).await {
                Ok(upstream) => {
                    if upstream.status().is_success() {
                        let gate = Arc::clone(&gate);
                        let conv_id = conv_id.clone();
                        tokio::spawn(async move { gate.confirm_stopped(&conv_id).await });
                    }
                    respond_with(upstream, None, gate.cfg.emit_no_persist, None, None)
                }
                Err(refusal) => refuse(&gate, &parts, refusal),
            }
        }
        Class::Unload {
            model,
            force,
            allow_pinned_unload,
            ..
        } => {
            let admin = gate.admin(&parts.headers);
            if force && !admin {
                log(
                    "gate.unload_refused",
                    &[
                        ("model", model.as_str().into()),
                        ("code", Refusal::AdminRequired.code().into()),
                    ],
                );
                return refuse(&gate, &parts, Refusal::AdminRequired);
            }
            if gate.cfg.admission.pinned_model.is_some() {
                let _ = gate.known(&model).await;
            }
            let clear_kept_internal = parts.extensions.get::<InternalClearKeptUnload>().is_some();
            let allow_pinned = clear_kept_internal || allow_pinned_unload;
            let (canonical, is_pinned) = gate.with(|inner, _| {
                let canon = inner.sched.canon(&model);
                let pinned = inner.sched.is_pinned_model(&canon);
                (canon, pinned)
            });
            if is_pinned && !allow_pinned {
                log(
                    "gate.unload_refused",
                    &[
                        ("model", canonical.as_str().into()),
                        ("code", Refusal::PinnedModelProtected.code().into()),
                        ("client", crate::client_label(&parts.headers).into()),
                    ],
                );
                return refuse(&gate, &parts, Refusal::PinnedModelProtected);
            }
            if is_pinned && allow_pinned_unload && !clear_kept_internal && !admin {
                log(
                    "gate.unload_refused",
                    &[
                        ("model", canonical.as_str().into()),
                        ("code", Refusal::AdminRequired.code().into()),
                        ("client", crate::client_label(&parts.headers).into()),
                    ],
                );
                return refuse(&gate, &parts, Refusal::AdminRequired);
            }
            let outgoing = if gate.cfg.lane_slot_affinity {
                match sanitize_outgoing_json(outgoing) {
                    Ok(o) => o,
                    Err(_) => return refuse(&gate, &parts, Refusal::InvalidJson),
                }
            } else {
                outgoing
            };
            let outgoing = match strip_allow_pinned_unload(outgoing) {
                Ok(o) => o,
                Err(_) => return refuse(&gate, &parts, Refusal::InvalidJson),
            };
            let allowed = gate.with(|inner, now| {
                inner
                    .sched
                    .admin_unload_with_break_glass(now, &model, force, by_hold, allow_pinned)
            });
            if let Err(refusal) = allowed {
                log(
                    "gate.unload_refused",
                    &[
                        ("model", canonical.as_str().into()),
                        ("code", refusal.code().into()),
                        ("client", crate::client_label(&parts.headers).into()),
                    ],
                );
                emit_refused(&gate, &parts, refusal);
                return respond::refusal(refusal);
            }
            if is_pinned && allow_pinned_unload && !clear_kept_internal {
                gate.emit_log(
                    "gate.pinned_unload_break_glass",
                    &[
                        ("model", canonical.as_str().into()),
                        ("force", force.into()),
                        ("admin", admin.into()),
                        ("client", crate::client_label(&parts.headers).into()),
                    ],
                );
            }
            log(
                if force {
                    "gate.force_unload"
                } else {
                    "gate.unload"
                },
                &[
                    ("model", canonical.as_str().into()),
                    ("client", crate::client_label(&parts.headers).into()),
                ],
            );
            // The unload and the report of its answer run on their own task: a client that
            // leaves meanwhile must not leave the scheduler waiting for an answer forever.
            let (tx, rx) = tokio::sync::oneshot::channel();
            let task_gate = Arc::clone(&gate);
            tokio::spawn(async move {
                let answer = forward(&task_gate, &parts, outgoing, permit, UNLOAD_TIMEOUT).await;
                let outcome = match &answer {
                    Ok(response) => crate::unload_outcome(response.status().as_u16()),
                    Err(_) => UnloadOutcome::Failed,
                };
                task_gate.invalidate_model_caps(&canonical);
                task_gate.with(|inner, now| inner.sched.unload_result(now, &canonical, outcome));
                task_gate.kick();
                let response = match answer {
                    Ok(upstream) => {
                        respond_with(upstream, None, task_gate.cfg.emit_no_persist, None, None)
                    }
                    Err(refusal) => refuse(&task_gate, &parts, refusal),
                };
                let _ = tx.send(response);
            });
            rx.await
                .unwrap_or_else(|_| respond::refusal(Refusal::EngineUnavailable))
        }
        Class::Reload => {
            let force = gate.admin(&parts.headers);
            if let Err(refusal) =
                gate.with(|inner, now| inner.sched.begin_maintenance_by(now, force, by_hold))
            {
                emit_refused(&gate, &parts, refusal);
                return respond::refusal(refusal);
            }
            gate.clear_model_caps();
            log("gate.reload", &[("forced", force.into())]);
            // The reload runs on its own task and holds the maintenance state until the router
            // has answered (bounded), whatever happens to the client: the router unloads changed
            // models during the reload, so nothing new may be admitted meanwhile.
            let (tx, rx) = tokio::sync::oneshot::channel();
            let task_gate = Arc::clone(&gate);
            tokio::spawn(async move {
                let maintenance = Maintenance {
                    gate: Arc::clone(&task_gate),
                };
                let timeout = task_gate.cfg.reload_timeout;
                let response = match forward(&task_gate, &parts, outgoing, permit, timeout).await {
                    Ok(upstream) => {
                        buffer_response(upstream, timeout, task_gate.cfg.emit_no_persist).await
                    }
                    Err(refusal) => refuse(&task_gate, &parts, refusal),
                };
                drop(maintenance);
                let _ = tx.send(response);
            });
            rx.await
                .unwrap_or_else(|_| respond::refusal(Refusal::EngineUnavailable))
        }
    }
}

/// The longest the router may take to answer an unload.
const UNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// The largest reload answer buffered (it is the model listing).
const MAX_RELOAD_ANSWER: usize = 8 * 1024 * 1024;

/// Ends the maintenance state when dropped (the reload answered, failed, or its task ended).
struct Maintenance {
    gate: Arc<Gate>,
}

impl Drop for Maintenance {
    fn drop(&mut self) {
        self.gate.with(|inner, _| inner.sched.end_maintenance());
        self.gate.kick();
    }
}

/// The conversation id the router keys stream sessions on (`x-conversation-id`), if usable.
fn conversation_id(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all("x-conversation-id").iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    value
        .to_str()
        .ok()
        .filter(|v| !v.is_empty() && v.len() <= inference_admission::classify::MAX_CONV_ID_BYTES)
        .map(str::to_owned)
}

/// Reads a whole (small) upstream answer, so it can be answered after the state it guards ended.
async fn buffer_response(
    upstream: axum::http::Response<Incoming>,
    limit: Duration,
    strip_no_persist: bool,
) -> Response {
    let (up_parts, up_body) = upstream.into_parts();
    let collected = tokio::time::timeout(
        limit,
        http_body_util::Limited::new(up_body, MAX_RELOAD_ANSWER).collect(),
    )
    .await;
    let Ok(Ok(collected)) = collected else {
        return respond::refusal(Refusal::EngineUnavailable);
    };
    let mut response = Response::new(Body::from(collected.to_bytes()));
    *response.status_mut() = up_parts.status;
    let listed = connection_listed(&up_parts.headers);
    for (name, value) in &up_parts.headers {
        if forwardable(name, &listed)
            && name != "content-length"
            && (!strip_no_persist || name != crate::prefill_policy::NO_PERSIST_HEADER)
        {
            response.headers_mut().append(name.clone(), value.clone());
        }
    }
    response
}

/// Maximum byte/character length of a sanitized request path emitted on `gate.refused`.
pub(crate) const MAX_LOG_PATH_BYTES: usize = 128;
/// Maximum byte/character length of a sanitized HTTP method emitted on `gate.refused`.
const MAX_LOG_METHOD_BYTES: usize = 16;

/// Sanitizes a request URI path for structured refusal logs: strips query strings and fragments,
/// strips control and non-ASCII characters (including CR/LF/NUL/tabs), and caps length at
/// [`MAX_LOG_PATH_BYTES`].
pub(crate) fn sanitize_log_path(raw: &str) -> String {
    let base = raw.split(['?', '#']).next().unwrap_or("");
    base.chars()
        .filter(|c| c.is_ascii() && !c.is_ascii_control())
        .take(MAX_LOG_PATH_BYTES)
        .collect()
}

fn sanitize_log_method(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_graphic())
        .take(MAX_LOG_METHOD_BYTES)
        .collect()
}

/// Emits a structured `gate.refused` event with code, HTTP method, sanitized bounded path,
/// validated client label + source, authenticated lane, and effective class. Never logs request
/// bodies, query strings, auth tokens, or raw headers.
fn emit_refused(gate: &Arc<Gate>, parts: &Parts, refusal: Refusal) {
    let (client, client_source) = crate::client_label_with_source(&parts.headers);
    let lane = crate::queue::lane_of_request(gate, &parts.headers);
    let class = crate::queue::class_for(&parts.headers, gate.cfg.default_class, lane);
    let method = sanitize_log_method(parts.method.as_str());
    let path = sanitize_log_path(parts.uri.path());
    gate.emit_log(
        "gate.refused",
        &[
            ("code", refusal.code().into()),
            ("method", method.into()),
            ("path", path.into()),
            ("client", client.into()),
            ("client_source", client_source.as_str().into()),
            ("lane", lane.label().into()),
            ("class", class.as_str().into()),
        ],
    );
}

fn refuse(gate: &Arc<Gate>, parts: &Parts, refusal: Refusal) -> Response {
    gate.count_refusal(refusal);
    emit_refused(gate, parts, refusal);
    respond::refusal(refusal)
}

/// Reads a request body completely, within the size and time limits and the gate-wide buffer.
async fn read_body(
    gate: &Arc<Gate>,
    mut body: Body,
    headers: &HeaderMap,
) -> Result<(Bytes, Option<OwnedSemaphorePermit>), Refusal> {
    let max = gate.cfg.max_body_bytes;
    if let Some(length) = headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
    {
        if length > max as u64 {
            return Err(Refusal::BodyTooLarge);
        }
    }
    let deadline = tokio::time::Instant::now() + gate.cfg.body_timeout;
    let mut buffer = BytesMut::new();
    let mut permit: Option<OwnedSemaphorePermit> = None;
    let mut held: u32 = 0;
    loop {
        let frame = match tokio::time::timeout_at(deadline, body.frame()).await {
            Err(_) => return Err(Refusal::BodyTimeout),
            Ok(None) => break,
            Ok(Some(Err(_))) => return Err(Refusal::BodyTimeout),
            Ok(Some(Ok(frame))) => frame,
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if buffer.len().saturating_add(data.len()) > max {
            return Err(Refusal::BodyTooLarge);
        }
        buffer.extend_from_slice(&data);
        let needed = u32::try_from(buffer.len().div_ceil(gate.buffer_unit)).unwrap_or(u32::MAX);
        if needed > held {
            let wait = deadline.min(tokio::time::Instant::now() + Duration::from_secs(5));
            let more = tokio::time::timeout_at(
                wait,
                Arc::clone(&gate.buffer).acquire_many_owned(needed - held),
            )
            .await;
            match more {
                Ok(Ok(more)) => {
                    match permit.as_mut() {
                        Some(permit) => permit.merge(more),
                        None => permit = Some(more),
                    }
                    held = needed;
                }
                _ => return Err(Refusal::GateBusy),
            }
        }
    }
    Ok((buffer.freeze(), permit))
}

/// Names listed in a `Connection` header are hop-by-hop as well.
fn connection_listed(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect()
}

fn forwardable(name: &HeaderName, listed: &[String]) -> bool {
    let name = name.as_str();
    !HOP_BY_HOP.contains(&name) && !listed.iter().any(|l| l == name)
}

const REROUTED_HEADER: &str = "x-noevia-rerouted";
const ROUTED_MODEL_HEADER: &str = "x-noevia-routed-model";
const REQUESTED_MODEL_HEADER: &str = "x-noevia-requested-model";

fn attach_reroute_headers(resp: &mut Response, rerouted: Option<&(String, String)>) {
    use axum::http::HeaderValue;
    let Some((requested, active)) = rerouted else {
        return;
    };
    resp.headers_mut().insert(
        HeaderName::from_static(REROUTED_HEADER),
        HeaderValue::from_static("true"),
    );
    if let Ok(val) = HeaderValue::from_str(active) {
        resp.headers_mut()
            .insert(HeaderName::from_static(ROUTED_MODEL_HEADER), val);
    }
    if let Ok(val) = HeaderValue::from_str(requested) {
        resp.headers_mut()
            .insert(HeaderName::from_static(REQUESTED_MODEL_HEADER), val);
    }
}

/// Apply `GATE_LOW_REASONING_BUDGET_TOKENS` ONLY when:
/// - the caller originally asked for `"low"` (never when `"medium"` was rounded down to `"low"`),
/// - thinking was not disabled,
/// - the target matches `GATE_LOW_REASONING_BUDGET_MODELS` (if configured) OR defaults to
///   `Lane::HermesAgent` on non-`enable_thinking` templates (never Qwen4 or non-Hermes users),
/// - and the caller did not supply an explicit reasoning/thinking token budget.
fn apply_scoped_low_budget(
    cfg: &crate::GateConfig,
    lane: crate::queue::Lane,
    canon: &str,
    caps: Option<&chat_template_caps::reasoning_effort::EffortCaps>,
    original_requested: &str,
    thinking_disabled: bool,
    body_val: &mut serde_json::Value,
) {
    let Some(budget) = cfg.low_reasoning_budget_tokens else {
        return;
    };
    if thinking_disabled || !original_requested.trim().eq_ignore_ascii_case("low") {
        return;
    }
    let in_scope = if !cfg.low_reasoning_budget_models.is_empty() {
        cfg.low_reasoning_budget_models.contains(canon)
    } else {
        lane == crate::queue::Lane::HermesAgent && caps.is_some_and(|c| !c.supports_enable_thinking)
    };
    if !in_scope {
        return;
    }
    if let Some(obj) = body_val.as_object_mut() {
        if !obj.contains_key("reasoning_budget_tokens")
            && !obj.contains_key("thinking_budget_tokens")
        {
            obj.insert(
                "reasoning_budget_tokens".to_owned(),
                serde_json::Value::Number(budget.into()),
            );
        }
    }
}

fn sanitize_outgoing_json(
    outgoing: Outgoing,
) -> Result<Outgoing, crate::prefill_policy::SlotSanitizeError> {
    match outgoing {
        Outgoing::Buffered(raw_bytes) => {
            crate::prefill_policy::sanitize_buffered_json_slot_keys(raw_bytes)
                .map(Outgoing::Buffered)
        }
        other => Ok(other),
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_model_request(
    gate: &Arc<Gate>,
    parts: &Parts,
    path: &str,
    model: &str,
    lane: crate::queue::Lane,
    rerouted: Option<(String, String)>,
    outgoing: Outgoing,
    mut guard: Option<InflightGuard>,
    eof_watch: Option<crate::eof_watch::EofWatchGuard>,
    permit: Option<OwnedSemaphorePermit>,
) -> Response {
    use axum::http::HeaderValue;
    if path.ends_with("/chat/completions") || path.ends_with("/completions") {
        if let Some(g) = guard.as_mut() {
            g.enable_decode_budget();
        }
    }
    use chat_template_caps::reasoning_effort::{
        clamp_without_caps, rewrite_top_level_effort, EffortCaps, MappedEffort, EFFORT_HEADER,
        MAX_ERROR_SNIFF,
    };

    let client = crate::client_label(&parts.headers);
    let class = crate::queue::meta_for(gate, &parts.headers, lane).class;
    let affinity_lane = crate::prefill_policy::AffinityLane::from_request(lane, class, &client);
    if let Some(g) = guard.as_mut() {
        g.set_affinity_lane(affinity_lane);
    }
    if !path.ends_with("/chat/completions") {
        let outgoing = if gate.cfg.lane_slot_affinity {
            match sanitize_outgoing_json(outgoing) {
                Ok(o) => o,
                Err(_) => {
                    if let Some(mut g) = guard {
                        g.mark_upstream_ended();
                    }
                    return refuse(gate, parts, Refusal::InvalidJson);
                }
            }
        } else {
            outgoing
        };
        let mut resp = send(gate, parts, outgoing, guard, None, eof_watch, permit).await;
        attach_reroute_headers(&mut resp, rerouted.as_ref());
        return resp;
    }
    let Outgoing::Buffered(raw_bytes) = outgoing else {
        if gate.cfg.lane_slot_affinity {
            if let Some(mut g) = guard {
                g.mark_upstream_ended();
            }
            return refuse(gate, parts, Refusal::InvalidJson);
        }
        let mut resp = send(gate, parts, outgoing, guard, None, eof_watch, permit).await;
        attach_reroute_headers(&mut resp, rerouted.as_ref());
        return resp;
    };
    let mut body_val = if gate.cfg.lane_slot_affinity {
        match crate::prefill_policy::parse_json_for_slot_sanitization(&raw_bytes) {
            Ok(val) => val,
            Err(_) => {
                if let Some(mut g) = guard {
                    g.mark_upstream_ended();
                }
                return refuse(gate, parts, Refusal::InvalidJson);
            }
        }
    } else {
        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw_bytes) else {
            let mut resp = send(
                gate,
                parts,
                Outgoing::Buffered(raw_bytes),
                guard,
                None,
                eof_watch,
                permit,
            )
            .await;
            attach_reroute_headers(&mut resp, rerouted.as_ref());
            return resp;
        };
        val
    };
    // M2: Normalize OpenRouter/Hermes `reasoning: {enabled, effort}` into top-level
    // `reasoning_effort`, respecting null/empty `reasoning_effort` and stripping stale `reasoning`.
    let mut body_mutated = normalize_reasoning_object(&mut body_val);

    let canon = gate.canon_model(model);
    let requested_effort = body_val
        .get("reasoning_effort")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);

    // H6: Per-request preserve_reasoning=false ONLY for Lane::HermesAgent when configured off,
    // never globally in models.ini.
    let need_hermes_no_preserve =
        !gate.cfg.hermes_preserve_reasoning && lane == crate::queue::Lane::HermesAgent;
    let caps = if requested_effort.is_some() || need_hermes_no_preserve {
        gate.fetch_effort_caps(&canon).await
    } else {
        None
    };

    if need_hermes_no_preserve
        && gate
            .ensure_runtime_props(&canon)
            .await
            .supports_preserve_reasoning
    {
        if let Some(obj) = body_val.as_object_mut() {
            let has_kw = obj
                .get("chat_template_kwargs")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|kw| kw.contains_key("preserve_reasoning"));
            if !has_kw {
                let entry = obj
                    .entry("chat_template_kwargs".to_owned())
                    .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                if let Some(kw) = entry.as_object_mut() {
                    kw.insert(
                        "preserve_reasoning".to_owned(),
                        serde_json::Value::Bool(false),
                    );
                    body_mutated = true;
                }
            }
        }
    }

    let mut slot_lease: Option<crate::SlotLease> = None;
    if gate.cfg.lane_slot_affinity {
        if gate.is_model_loaded(&canon) {
            let _ = gate.ensure_runtime_props(&canon).await;
        }
        let (decision, lease) = gate.reserve_slot(&canon, affinity_lane);
        if let Some(lease) = lease {
            if let Some(g) = guard.as_mut() {
                g.set_slot_lease(lease);
            } else {
                // Arrival::Pass: hold the RAII lease directly across the upstream call and
                // response body stream so slot_busy can never leak.
                slot_lease = Some(lease);
            }
        }
        let slot_res =
            crate::prefill_policy::apply_slot_to_body(&mut body_val, true, decision, affinity_lane);
        if slot_res.mutated {
            body_mutated = true;
        }
        if let Some(g) = guard.as_mut() {
            g.set_slot_requested(slot_res.requested_slot);
        }
    } else if gate.cfg.log_cache_stats {
        let requested_slot = body_val
            .get("id_slot")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n < crate::prefill_policy::MAX_SLOT_ID);
        if let Some(g) = guard.as_mut() {
            g.set_slot_requested(requested_slot);
        }
    }

    let Some(requested_effort) = requested_effort else {
        let out_bytes = if body_mutated {
            match crate::body_json::encode(&raw_bytes, &body_val) {
                Ok(v) => Bytes::from(v),
                Err(_) if gate.cfg.lane_slot_affinity => {
                    if let Some(mut g) = guard {
                        g.mark_upstream_ended();
                    }
                    return refuse(gate, parts, Refusal::InvalidJson);
                }
                Err(_) => raw_bytes,
            }
        } else {
            raw_bytes
        };
        let mut resp = send(
            gate,
            parts,
            Outgoing::Buffered(out_bytes),
            guard,
            slot_lease,
            eof_watch,
            permit,
        )
        .await;
        attach_reroute_headers(&mut resp, rerouted.as_ref());
        return resp;
    };

    let allow_above_high = gate.admin(&parts.headers);
    let can_retry_400 = caps.as_ref().is_none_or(|c| c.partial);
    let mut effort_header: Option<String> = None;
    let mut effective_requested = requested_effort.clone();

    let mut thinking_disabled = false;
    if let Some(ref c) = caps {
        if let Some(rw) = rewrite_top_level_effort(&mut body_val, c, allow_above_high) {
            let disable_thinking = matches!(
                rw.mapped,
                MappedEffort::DisableThinking | MappedEffort::DisableWithBudgetZero(_)
            );
            thinking_disabled = disable_thinking;
            if rw.mapped.was_changed() {
                log(
                    "gate.reasoning_effort_remap",
                    &[
                        ("model", canon.as_str().into()),
                        ("requested", rw.requested.as_str().into()),
                        ("applied", rw.mapped.header_value().into()),
                        ("enable_thinking", (!disable_thinking).into()),
                    ],
                );
            }
            if let Some(applied) = rw.mapped.applied_str() {
                effective_requested = applied.to_owned();
            }
            effort_header = Some(rw.mapped.header_value().to_owned());
        }
    } else {
        // M5: when /props is unavailable (e.g. cold start), keep exact prior behavior.
        let clamped = clamp_without_caps(&requested_effort, allow_above_high);
        if let MappedEffort::Keep(ref norm) = clamped {
            if norm != &requested_effort {
                if let Some(obj) = body_val.as_object_mut() {
                    obj.insert(
                        "reasoning_effort".to_owned(),
                        serde_json::Value::String(norm.clone()),
                    );
                }
                effective_requested = norm.clone();
            }
        } else if let MappedEffort::Remapped(ref new_lvl) = clamped {
            if let Some(obj) = body_val.as_object_mut() {
                obj.insert(
                    "reasoning_effort".to_owned(),
                    serde_json::Value::String(new_lvl.clone()),
                );
            }
            log(
                "gate.reasoning_effort_remap",
                &[
                    ("model", canon.as_str().into()),
                    ("requested", requested_effort.as_str().into()),
                    ("applied", new_lvl.as_str().into()),
                ],
            );
            effective_requested = new_lvl.clone();
        }
        effort_header = Some(clamped.header_value().to_owned());
    }

    // H4: Scoped low reasoning budget (never global, never rounds medium down).
    apply_scoped_low_budget(
        &gate.cfg,
        lane,
        &canon,
        caps.as_ref(),
        &requested_effort,
        thinking_disabled,
        &mut body_val,
    );

    let send_bytes = match crate::body_json::encode(&raw_bytes, &body_val) {
        Ok(v) => Bytes::from(v),
        Err(_) if gate.cfg.lane_slot_affinity => {
            if let Some(mut g) = guard {
                g.mark_upstream_ended();
            }
            return refuse(gate, parts, Refusal::InvalidJson);
        }
        Err(_) => raw_bytes.clone(),
    };

    let upstream = match forward(
        gate,
        parts,
        Outgoing::Buffered(send_bytes),
        permit,
        gate.cfg.header_timeout,
    )
    .await
    {
        Ok(u) => u,
        Err(refusal) => {
            if let Some(mut guard) = guard {
                guard.mark_upstream_ended();
            }
            return refuse(gate, parts, refusal);
        }
    };

    let mut final_resp = if upstream.status().as_u16() == 400 && can_retry_400 {
        use http_body_util::BodyExt as _;
        let sniff_timeout = max_wait_from_headers(gate, &parts.headers)
            .ok()
            .map_or(Duration::from_secs(5), |ms| {
                Duration::from_millis(ms).min(Duration::from_secs(5))
            });
        let (up_parts, mut up_body) = upstream.into_parts();
        let mut sniff_buf = Vec::new();
        let _ = tokio::time::timeout(sniff_timeout, async {
            while sniff_buf.len() < MAX_ERROR_SNIFF {
                match up_body.frame().await {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            let take = (MAX_ERROR_SNIFF - sniff_buf.len()).min(data.len());
                            if let Some(slice) = data.get(..take) {
                                sniff_buf.extend_from_slice(slice);
                            }
                        }
                    }
                    _ => break,
                }
            }
        })
        .await;
        let err_bytes = Bytes::from(sniff_buf);
        if let Some(parsed_caps) =
            EffortCaps::from_supported_levels_error(&err_bytes, &effective_requested)
        {
            let merged_caps = gate.effort_caps.merge_partial(canon.clone(), parsed_caps);
            let mut retry_thinking_disabled = thinking_disabled;
            if let Some(rw) =
                rewrite_top_level_effort(&mut body_val, &merged_caps, allow_above_high)
            {
                retry_thinking_disabled = matches!(
                    rw.mapped,
                    MappedEffort::DisableThinking | MappedEffort::DisableWithBudgetZero(_)
                );
                log(
                    "gate.reasoning_effort_remap",
                    &[
                        ("model", canon.as_str().into()),
                        ("requested", requested_effort.as_str().into()),
                        ("applied", rw.mapped.header_value().into()),
                    ],
                );
                effort_header = Some(rw.mapped.header_value().to_owned());
            }
            apply_scoped_low_budget(
                &gate.cfg,
                lane,
                &canon,
                Some(&merged_caps),
                &requested_effort,
                retry_thinking_disabled,
                &mut body_val,
            );
            let retry_bytes = match crate::body_json::encode(&raw_bytes, &body_val) {
                Ok(v) => Bytes::from(v),
                Err(_) if gate.cfg.lane_slot_affinity => {
                    if let Some(mut g) = guard {
                        g.mark_upstream_ended();
                    }
                    return refuse(gate, parts, Refusal::InvalidJson);
                }
                Err(_) => raw_bytes,
            };
            match forward(
                gate,
                parts,
                Outgoing::Buffered(retry_bytes),
                None,
                gate.cfg.header_timeout,
            )
            .await
            {
                Ok(u2) => respond_with(u2, guard, gate.cfg.emit_no_persist, slot_lease, eof_watch),
                Err(refusal) => {
                    if let Some(mut guard) = guard {
                        guard.mark_upstream_ended();
                    }
                    refuse(gate, parts, refusal)
                }
            }
        } else {
            if let Some(mut guard) = guard {
                if let Some(live) = guard.live() {
                    live.error_answer(up_parts.status.as_u16(), &err_bytes);
                }
                guard.mark_upstream_ended();
            }
            let mut resp = Response::new(Body::from(err_bytes));
            *resp.status_mut() = up_parts.status;
            let listed = connection_listed(&up_parts.headers);
            for (name, value) in &up_parts.headers {
                if forwardable(name, &listed)
                    && name != "content-length"
                    && (!gate.cfg.emit_no_persist
                        || name != crate::prefill_policy::NO_PERSIST_HEADER)
                {
                    resp.headers_mut().append(name.clone(), value.clone());
                }
            }
            resp
        }
    } else {
        respond_with(
            upstream,
            guard,
            gate.cfg.emit_no_persist,
            slot_lease,
            eof_watch,
        )
    };

    if let Some(hdr) = effort_header {
        if let Ok(val) = HeaderValue::from_str(&hdr) {
            final_resp
                .headers_mut()
                .insert(HeaderName::from_static(EFFORT_HEADER), val);
        }
    }
    attach_reroute_headers(&mut final_resp, rerouted.as_ref());
    final_resp
}

async fn send(
    gate: &Arc<Gate>,
    parts: &Parts,
    outgoing: Outgoing,
    guard: Option<InflightGuard>,
    slot_lease: Option<crate::SlotLease>,
    eof_watch: Option<crate::eof_watch::EofWatchGuard>,
    permit: Option<OwnedSemaphorePermit>,
) -> Response {
    match forward(gate, parts, outgoing, permit, gate.cfg.header_timeout).await {
        Ok(upstream) => respond_with(
            upstream,
            guard,
            gate.cfg.emit_no_persist,
            slot_lease,
            eof_watch,
        ),
        Err(refusal) => {
            if let Some(mut guard) = guard {
                guard.mark_upstream_ended();
            }
            refuse(gate, parts, refusal)
        }
    }
}

/// Sends the request to the router; `Err` when no answer came (the router counts as unreachable
/// when the connection itself failed).
async fn forward(
    gate: &Arc<Gate>,
    parts: &Parts,
    outgoing: Outgoing,
    permit: Option<OwnedSemaphorePermit>,
    timeout: Duration,
) -> Result<axum::http::Response<Incoming>, Refusal> {
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    let mut builder = axum::http::Request::builder()
        .method(parts.method.clone())
        .uri(format!("{}{}", gate.cfg.upstream, path_and_query));
    let listed = connection_listed(&parts.headers);
    if let Some(headers) = builder.headers_mut() {
        for (name, value) in &parts.headers {
            // The gate frames the forwarded body itself (its length or chunking), and answers
            // `expect` itself; neither is passed on. It has read the body as JSON, so it also says
            // itself what the body is: no `content-*` header of the caller goes on.
            let skip = !forwardable(name, &listed)
                || GATE_HEADERS.contains(&name.as_str())
                || (gate.cfg.emit_no_persist && name == crate::prefill_policy::NO_PERSIST_HEADER)
                || name == "host"
                || name.as_str().starts_with("content-")
                || name == "expect";
            if !skip {
                headers.append(name.clone(), value.clone());
            }
        }
        if matches!(outgoing, Outgoing::Buffered(_)) {
            headers.insert(
                "content-type",
                axum::http::HeaderValue::from_static("application/json"),
            );
        }
        // When INFERENCE_GATE_EMIT_NO_PERSIST=1, fail closed: insert canonical
        // `X-Noevia-No-Persist: 1` AFTER copying/filtering so neither caller-supplied `0`,
        // duplicate headers, nor `Connection: x-noevia-no-persist` can strip or override it.
        // When OFF, leave the wire strictly byte-identical to `origin/main`.
        if gate.cfg.emit_no_persist {
            let lane = crate::queue::lane_of_request(gate, &parts.headers);
            let taint = crate::prefill_policy::classify_taint(lane, &parts.headers);
            if crate::prefill_policy::should_emit_no_persist(true, taint) {
                headers.insert(
                    HeaderName::from_static(crate::prefill_policy::NO_PERSIST_HEADER),
                    axum::http::HeaderValue::from_static("1"),
                );
            }
        }
    }
    let body = match outgoing {
        Outgoing::Buffered(bytes) => Body::from(bytes),
        Outgoing::Empty => Body::empty(),
    };
    let Ok(request) = builder.body(body) else {
        return Err(Refusal::InvalidPath);
    };
    let answer = tokio::time::timeout(timeout, gate.client.request(request)).await;
    drop(permit);
    match answer {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(err)) => {
            if err.is_connect() {
                gate.with(|inner, now| inner.sched.router_unreachable(now));
                gate.kick();
            }
            Err(Refusal::EngineUnavailable)
        }
        Err(_) => Err(Refusal::EngineUnavailable),
    }
}

/// The router's answer, passed on; `guard` keeps the request counted until its body ends.
fn respond_with(
    upstream: axum::http::Response<Incoming>,
    guard: Option<InflightGuard>,
    strip_no_persist: bool,
    slot_lease: Option<crate::SlotLease>,
    eof_watch: Option<crate::eof_watch::EofWatchGuard>,
) -> Response {
    let (up_parts, up_body) = upstream.into_parts();
    let event_stream = up_parts
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().starts_with("text/event-stream"));
    let guard = guard.map(|mut guard| {
        // Only the session's own event stream reaching its end means the generation ended; an
        // error answer (offset lost, model loading, not found) is a complete body too.
        if !(up_parts.status.is_success() && event_stream) {
            guard.clear_resume_of();
        }
        guard
    });
    if up_parts.status == StatusCode::SWITCHING_PROTOCOLS {
        if let Some(mut guard) = guard {
            guard.mark_upstream_ended();
        }
        return respond::empty(StatusCode::BAD_GATEWAY);
    }
    let guard = guard.map(|mut guard| {
        guard.mark_headers_received();
        if let Some(live) = guard.live() {
            live.headers(up_parts.status.as_u16(), event_stream);
        }
        guard
    });
    let decode_budget = guard.as_ref().and_then(|g| {
        if event_stream && up_parts.status.is_success() {
            g.decode_budget_params().map(|(rx, secs, tokens, grace)| {
                DecodeBudget::new(
                    rx,
                    Duration::from_secs(secs),
                    tokens,
                    Duration::from_secs(grace),
                )
            })
        } else {
            None
        }
    });
    let strips = guard
        .as_ref()
        .and_then(InflightGuard::live_ref)
        .is_some_and(crate::live::LiveCall::strips);
    let shortened = decode_budget.is_some() || strips;
    let body = match guard {
        Some(guard) => {
            let stats_scanner = guard
                .log_cache_stats()
                .then(|| crate::prefill_policy::CacheStatsScanner::new(event_stream));
            Body::new(GuardedBody {
                inner: Some(up_body),
                scanner: event_stream.then(crate::queue::TokenScanner::default),
                stats_scanner,
                first_token_seen: false,
                decode_budget,
                tail: None,
                tail_sent: false,
                trailing_newlines: 2,
                strip_no_persist,
                strips,
                late: None,
                late_waited: false,
                guard: Some(guard),
            })
        }
        None if strip_no_persist || slot_lease.is_some() || eof_watch.is_some() => {
            Body::new(ProxyBody {
                inner: up_body,
                strip_no_persist,
                _slot_lease: slot_lease,
                _eof_watch: eof_watch,
            })
        }
        None => Body::new(up_body),
    };
    let mut response = Response::new(body);
    *response.status_mut() = up_parts.status;
    let listed = connection_listed(&up_parts.headers);
    for (name, value) in &up_parts.headers {
        if forwardable(name, &listed)
            && !(shortened && name == "content-length")
            && (!strip_no_persist || name != crate::prefill_policy::NO_PERSIST_HEADER)
        {
            response.headers_mut().append(name.clone(), value.clone());
        }
    }
    response
}

const PREEMPT_SSE_LENGTH_TAIL: &[u8] = b"data: {\"id\":\"gate-yield\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
const PREEMPT_SSE_DONE_ONLY: &[u8] = b"data: [DONE]\n\n";

fn make_preempt_tail(include_length: bool, trailing_newlines: u8) -> Bytes {
    let prefix: &[u8] = match trailing_newlines {
        0 => b"\n\n",
        1 => b"\n",
        _ => b"",
    };
    let suffix = if include_length {
        PREEMPT_SSE_LENGTH_TAIL
    } else {
        PREEMPT_SSE_DONE_ONLY
    };
    if prefix.is_empty() {
        return Bytes::from_static(suffix);
    }
    let mut buf = Vec::with_capacity(prefix.len() + suffix.len());
    buf.extend_from_slice(prefix);
    buf.extend_from_slice(suffix);
    Bytes::from(buf)
}

fn update_trailing_newlines(current: &mut u8, data: &[u8]) {
    for &b in data {
        if b == b'\n' {
            *current = (*current).saturating_add(1).min(2);
        } else if b != b'\r' {
            *current = 0;
        }
    }
}

type WatchWaitFut = std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Option<(tokio::sync::watch::Receiver<bool>, bool)>> + Send,
    >,
>;

fn watch_next(mut rx: tokio::sync::watch::Receiver<bool>) -> WatchWaitFut {
    Box::pin(async move {
        rx.changed().await.ok()?;
        let val = *rx.borrow_and_update();
        Some((rx, val))
    })
}

enum YieldDecision {
    Continue,
    YieldWithLength,
    YieldDoneOnly,
}

struct DecodeBudget {
    watch_fut: Option<WatchWaitFut>,
    budget_duration: Duration,
    budget_tokens: u64,
    tool_grace: Duration,
    wait_started: Option<std::time::Instant>,
    tokens_since_wait: u64,
    in_tool_call: bool,
    saw_finish_reason: bool,
    saw_done: bool,
    grace_deadline: Option<std::time::Instant>,
    sleep_deadline: Option<std::time::Instant>,
    sleep: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl DecodeBudget {
    fn new(
        mut rx: tokio::sync::watch::Receiver<bool>,
        budget_duration: Duration,
        budget_tokens: u64,
        tool_grace: Duration,
    ) -> Self {
        let initial_waiting = *rx.borrow_and_update();
        let now = std::time::Instant::now();
        let mut this = Self {
            watch_fut: Some(watch_next(rx)),
            budget_duration,
            budget_tokens,
            tool_grace,
            wait_started: None,
            tokens_since_wait: 0,
            in_tool_call: false,
            saw_finish_reason: false,
            saw_done: false,
            grace_deadline: None,
            sleep_deadline: None,
            sleep: None,
        };
        if initial_waiting {
            this.on_user_waiting_changed(true, now);
        }
        this
    }

    fn arm_sleep(&mut self, deadline: std::time::Instant) {
        if self.sleep_deadline == Some(deadline) && self.sleep.is_some() {
            return;
        }
        let target = tokio::time::Instant::from_std(deadline);
        if let Some(sleep) = self.sleep.as_mut() {
            sleep.as_mut().reset(target);
        } else {
            self.sleep = Some(Box::pin(tokio::time::sleep_until(target)));
        }
        self.sleep_deadline = Some(deadline);
    }

    fn clear_sleep(&mut self) {
        self.sleep = None;
        self.sleep_deadline = None;
    }

    fn on_user_waiting_changed(&mut self, waiting: bool, now: std::time::Instant) {
        if waiting {
            if self.wait_started.is_none() {
                self.wait_started = Some(now);
                self.tokens_since_wait = 0;
                self.grace_deadline = None;
                self.arm_sleep(now + self.budget_duration);
            }
        } else {
            self.wait_started = None;
            self.tokens_since_wait = 0;
            self.grace_deadline = None;
            self.clear_sleep();
        }
    }

    fn on_frame(
        &mut self,
        scan: crate::queue::ScanResult,
        now: std::time::Instant,
    ) -> YieldDecision {
        if self.wait_started.is_some() {
            self.tokens_since_wait = self.tokens_since_wait.saturating_add(scan.token_chunks);
        }
        self.in_tool_call = scan.in_tool_call;
        if scan.saw_finish_reason {
            self.saw_finish_reason = true;
        }
        if scan.saw_done {
            self.saw_done = true;
            return YieldDecision::Continue;
        }
        self.evaluate(now)
    }

    fn evaluate(&mut self, now: std::time::Instant) -> YieldDecision {
        let Some(started) = self.wait_started else {
            return YieldDecision::Continue;
        };
        if self.saw_done {
            return YieldDecision::Continue;
        }
        let elapsed = now.saturating_duration_since(started);
        let budget_hit =
            elapsed >= self.budget_duration || self.tokens_since_wait >= self.budget_tokens;
        if !budget_hit {
            return YieldDecision::Continue;
        }
        // Let an in-progress `tool_calls` delta or an already-emitted `finish_reason` close
        // within the bounded grace window instead of slicing JSON or overwriting `finish_reason`.
        if self.in_tool_call || self.saw_finish_reason {
            if self.tool_grace.is_zero() {
                return if self.saw_finish_reason {
                    YieldDecision::YieldDoneOnly
                } else {
                    YieldDecision::YieldWithLength
                };
            }
            let deadline = *self
                .grace_deadline
                .get_or_insert_with(|| now + self.tool_grace);
            if now >= deadline {
                return if self.saw_finish_reason {
                    YieldDecision::YieldDoneOnly
                } else {
                    YieldDecision::YieldWithLength
                };
            }
            self.arm_sleep(deadline);
            return YieldDecision::Continue;
        }
        YieldDecision::YieldWithLength
    }

    fn poll_signals(&mut self, cx: &mut Context<'_>) -> YieldDecision {
        use std::future::Future;
        // Drain any pending watch transitions so the waker stays armed for the next change.
        while let Some(fut) = self.watch_fut.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Ready(Some((rx, waiting))) => {
                    self.on_user_waiting_changed(waiting, std::time::Instant::now());
                    self.watch_fut = Some(watch_next(rx));
                }
                Poll::Ready(None) => {
                    self.watch_fut = None;
                    break;
                }
                Poll::Pending => break,
            }
        }
        let now = std::time::Instant::now();
        loop {
            let decision = self.evaluate(now);
            if !matches!(decision, YieldDecision::Continue) {
                return decision;
            }
            let Some(sleep) = self.sleep.as_mut() else {
                return YieldDecision::Continue;
            };
            match sleep.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    self.clear_sleep();
                    // Re-evaluate with the current instant (handles budget -> tool grace transition).
                    let next = self.evaluate(std::time::Instant::now());
                    if !matches!(next, YieldDecision::Continue) {
                        return next;
                    }
                    if self.sleep.is_none() {
                        return YieldDecision::Continue;
                    }
                }
                Poll::Pending => return YieldDecision::Continue,
            }
        }
    }
}

/// The router's response body; the request counts as in flight until it ends or is dropped
/// (the client went away, which also closes the router connection and stops the generation).
struct GuardedBody {
    inner: Option<Incoming>,
    /// Reads the event stream for answer tokens and (when decode budgeting is enabled) ongoing
    /// token counts and `tool_calls` state.
    scanner: Option<crate::queue::TokenScanner>,
    stats_scanner: Option<crate::prefill_policy::CacheStatsScanner>,
    first_token_seen: bool,
    decode_budget: Option<DecodeBudget>,
    tail: Option<Bytes>,
    tail_sent: bool,
    trailing_newlines: u8,
    strip_no_persist: bool,
    /// The live status takes its progress events out of the stream.
    strips: bool,
    /// What came after the last, incomplete line of such a stream.
    late: Option<Result<Frame<Bytes>, hyper::Error>>,
    late_waited: bool,
    guard: Option<InflightGuard>,
}

/// Lightweight body wrapper for unguarded (`Arrival::Pass` / `Resume` / `Unload`) responses when
/// we must strip `x-noevia-no-persist` from chunked trailers and/or hold an RAII [`SlotLease`]
/// until the response body completes or drops.
struct ProxyBody {
    inner: Incoming,
    strip_no_persist: bool,
    _slot_lease: Option<crate::SlotLease>,
    _eof_watch: Option<crate::eof_watch::EofWatchGuard>,
}

fn strip_no_persist_from_frame(frame: &mut Frame<Bytes>) {
    if let Some(trailers) = frame.trailers_mut() {
        trailers.remove(crate::prefill_policy::NO_PERSIST_HEADER);
    }
}

impl HttpBody for ProxyBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let mut poll = Pin::new(&mut self.inner).poll_frame(cx);
        if self.strip_no_persist {
            if let Poll::Ready(Some(Ok(ref mut frame))) = poll {
                strip_no_persist_from_frame(frame);
            }
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl GuardedBody {
    fn release_preempted_guard(&mut self) {
        if let Some(mut guard) = self.guard.take() {
            guard.mark_preempted();
            drop(guard);
        }
    }

    /// The part of a line the live status still holds back.
    fn held_back(&mut self) -> Bytes {
        self.guard
            .as_mut()
            .and_then(InflightGuard::live)
            .map(crate::live::LiveCall::rest)
            .unwrap_or_default()
    }

    fn preempt_tail(&mut self, include_length: bool) -> Bytes {
        let held = self.held_back();
        update_trailing_newlines(&mut self.trailing_newlines, &held);
        let tail = make_preempt_tail(include_length, self.trailing_newlines);
        if held.is_empty() {
            return tail;
        }
        [held, tail].concat().into()
    }

    fn begin_preempt_tail(&mut self, include_length: bool) {
        self.inner = None;
        self.decode_budget = None;
        self.tail = Some(self.preempt_tail(include_length));
        // Release the scheduler slot immediately alongside dropping upstream so client TCP
        // backpressure before the next `poll_frame` cannot pin the slot.
        self.release_preempted_guard();
    }

    fn emit_tail_now(&mut self, tail: Bytes) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        self.inner = None;
        self.decode_budget = None;
        self.tail = None;
        self.tail_sent = true;
        self.release_preempted_guard();
        Poll::Ready(Some(Ok(Frame::data(tail))))
    }

    /// The next frame of the answer, as the client gets it; an empty one when all of it was taken out.
    fn poll_answer(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        if let Some(tail) = self.tail.take() {
            return self.emit_tail_now(tail);
        }
        if let Some(budget) = self.decode_budget.as_mut() {
            match budget.poll_signals(cx) {
                YieldDecision::Continue => {}
                YieldDecision::YieldWithLength => {
                    let tail = self.preempt_tail(true);
                    return self.emit_tail_now(tail);
                }
                YieldDecision::YieldDoneOnly => {
                    let tail = self.preempt_tail(false);
                    return self.emit_tail_now(tail);
                }
            }
        }
        let Some(inner) = self.inner.as_mut() else {
            return Poll::Ready(None);
        };
        let mut poll = Pin::new(inner).poll_frame(cx);
        let is_end = self.inner.as_ref().is_some_and(HttpBody::is_end_stream);
        let raw = match &poll {
            Poll::Ready(Some(Ok(frame))) => frame.data_ref().cloned(),
            _ => None,
        };
        let mut held = Bytes::new();
        if let Some(raw) = &raw {
            if let Some(live) = self.guard.as_mut().and_then(InflightGuard::live) {
                let mut out = live.feed(raw);
                if is_end && live.holds() {
                    out = [out, live.rest()].concat().into();
                }
                poll = Poll::Ready(Some(Ok(Frame::data(out))));
            }
        } else if poll.is_ready() {
            // The answer ends, or breaks off, in the middle of a line that was held back: the client
            // gets that part first.
            held = self.held_back();
        }
        if self.strip_no_persist {
            if let Poll::Ready(Some(Ok(ref mut frame))) = poll {
                strip_no_persist_from_frame(frame);
            }
        }
        if let Poll::Ready(Some(Ok(ref frame))) = poll {
            if let Some(data) = frame.data_ref() {
                if let Some(stats) = self.stats_scanner.as_mut() {
                    stats.feed(data);
                }
                if self.decode_budget.is_some() {
                    update_trailing_newlines(&mut self.trailing_newlines, data);
                }
                if let Some(scanner) = self.scanner.as_mut() {
                    let scan = scanner.feed_scan(data);
                    if scan.saw_token && !self.first_token_seen {
                        self.first_token_seen = true;
                        if let Some(guard) = self.guard.as_mut() {
                            guard.mark_streaming();
                        }
                        if self.decode_budget.is_none() {
                            self.scanner = None;
                        }
                    }
                    if !is_end {
                        if let Some(budget) = self.decode_budget.as_mut() {
                            match budget.on_frame(scan, std::time::Instant::now()) {
                                YieldDecision::Continue => {}
                                YieldDecision::YieldWithLength => {
                                    // Drop upstream and release the slot immediately; deliver the
                                    // synthetic tail on the next poll right after this frame.
                                    self.begin_preempt_tail(true);
                                }
                                YieldDecision::YieldDoneOnly => {
                                    self.begin_preempt_tail(false);
                                }
                            }
                        }
                    }
                }
            }
        }
        match &poll {
            Poll::Ready(None) => {
                self.inner = None;
                if let Some(mut guard) = self.guard.take() {
                    if let Some(mut stats) = self.stats_scanner.take() {
                        guard.set_cache_stats(stats.finish());
                    }
                    guard.complete();
                }
            }
            Poll::Ready(Some(Ok(_))) if is_end => {
                self.inner = None;
                if let Some(mut guard) = self.guard.take() {
                    if let Some(mut stats) = self.stats_scanner.take() {
                        guard.set_cache_stats(stats.finish());
                    }
                    guard.complete();
                }
            }
            Poll::Ready(Some(Err(_))) => {
                self.inner = None;
                if let Some(mut guard) = self.guard.take() {
                    if let Some(mut stats) = self.stats_scanner.take() {
                        guard.set_cache_stats(stats.finish());
                    }
                    guard.mark_upstream_ended();
                }
            }
            _ => {}
        }
        if !held.is_empty() {
            if let Poll::Ready(late) = poll {
                self.late = late;
            }
            return Poll::Ready(Some(Ok(Frame::data(held))));
        }
        poll
    }
}

impl HttpBody for GuardedBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        if let Some(late) = self.late.take() {
            if late.is_err() && !std::mem::replace(&mut self.late_waited, true) {
                // An error ends the connection at once: what was sent just before has to leave first,
                // which it does when this says that nothing is ready.
                self.late = Some(late);
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            return Poll::Ready(Some(late));
        }
        loop {
            let polled = self.poll_answer(cx);
            let nothing_left = self.strips
                && matches!(&polled, Poll::Ready(Some(Ok(f))) if f.data_ref().is_some_and(Bytes::is_empty));
            if !nothing_left {
                return polled;
            }
            if self.is_end_stream() {
                return Poll::Ready(None);
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        if self.late.is_some() {
            return false;
        }
        match (&self.inner, &self.tail) {
            (Some(inner), None) => inner.is_end_stream(),
            (None, Some(_)) => false,
            (None, None) => true,
            (Some(_), Some(_)) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        // Never expose an exact upstream Content-Length while decode budgeting may truncate the
        // stream early, or the live status takes events out of it; otherwise hyper HTTP/1.1 re-synthesizes Content-Length and aborts the
        // client response on preemption.
        if self.strips || self.decode_budget.is_some() || self.tail.is_some() || self.tail_sent {
            return SizeHint::default();
        }
        match &self.inner {
            Some(inner) => inner.size_hint(),
            None => SizeHint::with_exact(0),
        }
    }
}

impl Drop for GuardedBody {
    fn drop(&mut self) {
        if let Some(mut guard) = self.guard.take() {
            if let Some(mut stats) = self.stats_scanner.take() {
                guard.set_cache_stats(stats.finish());
            }
            if self.inner.as_ref().is_some_and(HttpBody::is_end_stream) {
                guard.complete();
            } else if self.tail_sent || self.tail.is_some() {
                guard.mark_preempted();
            }
        }
    }
}

/// Rewrite the top-level `"model"` field of a buffered JSON request body to `target_model`.
fn rewrite_body_model(outgoing: Outgoing, target_model: &str) -> Result<Outgoing, ()> {
    let Outgoing::Buffered(raw) = outgoing else {
        return Err(());
    };
    let mut val = serde_json::from_slice::<serde_json::Value>(&raw).map_err(|_| ())?;
    let obj = val.as_object_mut().ok_or(())?;
    if !obj.contains_key("model") {
        return Err(());
    }
    obj.insert(
        "model".to_owned(),
        serde_json::Value::String(target_model.to_owned()),
    );
    let encoded = crate::body_json::encode(&raw, &val).map_err(|_| ())?;
    Ok(Outgoing::Buffered(Bytes::from(encoded)))
}

/// Strips the gate-only break-glass field `allow_pinned_unload` from `POST /models/unload`
/// bodies before forwarding to the upstream router (for both `true` and `false`, on pinned and
/// non-pinned unloads alike, so the gate-only key never leaks upstream).
fn strip_allow_pinned_unload(outgoing: Outgoing) -> Result<Outgoing, ()> {
    let Outgoing::Buffered(raw) = outgoing else {
        return Ok(outgoing);
    };
    let mut val: serde_json::Value = serde_json::from_slice(&raw).map_err(|_| ())?;
    let removed = val
        .as_object_mut()
        .is_some_and(|obj| obj.remove("allow_pinned_unload").is_some());
    if !removed {
        return Ok(Outgoing::Buffered(raw));
    }
    let encoded = crate::body_json::encode(&raw, &val).map_err(|_| ())?;
    Ok(Outgoing::Buffered(Bytes::from(encoded)))
}

/// Whether `model` is the configured active-model alias. A model the router really lists under
/// that name is never hidden: the name then means that model.
async fn is_active_alias(gate: &Arc<Gate>, model: &str) -> bool {
    if gate.cfg.active_model_alias.as_deref() != Some(model) {
        return false;
    }
    // The alias itself is never listed, so this also reads a fresh listing.
    gate.read_listing_for(model).await;
    let listed = gate.lock().sched.lists(model);
    if listed {
        gate.emit_log("gate.active_alias_is_a_model", &[("model", model.into())]);
    }
    !listed
}

/// A person's own request (the `user` lane, proven) that brings no lease of its own.
fn is_owner_without_lease(gate: &Arc<Gate>, headers: &axum::http::HeaderMap) -> bool {
    let lane = crate::queue::lane_of_request(gate, headers);
    crate::queue::meta_for(gate, headers, lane).class == inference_admission::Priority::User
        && !headers.contains_key("x-noevia-lease")
}

/// The strictly loaded chat model that stands for the active-model alias, or the refusal to
/// send: `engine_busy` while a load is in progress, else `automated_load_denied`.
fn active_chat_model(gate: &Arc<Gate>, parts: &Parts) -> Result<String, Box<Response>> {
    let (loaded, transitioning) = gate.with(|inner, _| {
        (
            inner.sched.loaded_chat_model().map(str::to_owned),
            inner.sched.is_transitioning(),
        )
    });
    loaded.ok_or_else(|| Box::new(no_chat_model(gate, parts, transitioning)))
}

fn no_chat_model(gate: &Arc<Gate>, parts: &Parts, transitioning: bool) -> Response {
    let refusal = if transitioning {
        Refusal::EngineBusy
    } else {
        Refusal::AutomatedLoadDenied
    };
    gate.emit_log(
        "gate.active_alias_unavailable",
        &[("code", refusal.code().into())],
    );
    gate.count_refusal(refusal);
    emit_refused(gate, parts, refusal);
    respond::refusal_with(
        refusal,
        "No model is loaded. Choose a model by name to load one.",
        transitioning,
        None,
    )
}

/// `uri` with the query pair `named` replaced by `model=<active>`, percent-encoded.
fn with_model_param(uri: &axum::http::Uri, named: &str, active: &str) -> axum::http::Uri {
    let encoded: String = active
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let pairs: Vec<String> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .map(|p| {
            if p == named {
                format!("model={encoded}")
            } else {
                p.to_owned()
            }
        })
        .collect();
    format!("{}?{}", uri.path(), pairs.join("&"))
        .parse()
        .unwrap_or_else(|_| uri.clone())
}

/// Whether this request may run on `model` only because its client is exempt from the owner hold that is on.
/// Asked after the grant, so it does not look at the listing: a newer one may already show the model gone,
/// and just then the request must not load it. Small models are not held and load as always.
fn goes_on_in_owner_hold(
    gate: &Arc<Gate>,
    meta: &inference_admission::ArrivalMeta,
    model: Option<&str>,
) -> bool {
    meta.hold_exempt
        && meta.class != inference_admission::Priority::User
        && gate.with(|inner, now| {
            inner.sched.owner_hold_active(now) && model.is_some_and(|m| !inner.sched.exempt(m))
        })
}

/// H5: Append `autoload=false` to an upstream URI, replacing any existing `autoload=` query
/// parameter so upstream llama-server can never load or wake a model on an automated no-load path.
fn with_autoload_false(uri: &axum::http::Uri) -> axum::http::Uri {
    let path = uri.path();
    let kept: Vec<&str> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.starts_with("autoload=") && *pair != "autoload")
        .collect();
    let mut next = String::from(path);
    next.push('?');
    for pair in kept {
        next.push_str(pair);
        next.push('&');
    }
    next.push_str("autoload=false");
    next.parse::<axum::http::Uri>()
        .unwrap_or_else(|_| uri.clone())
}

struct ChatRequestNeeds {
    needs_vision: bool,
    needs_tools: bool,
    est_tokens: u32,
}

fn inspect_chat_request_needs(outgoing: &Outgoing) -> ChatRequestNeeds {
    let Outgoing::Buffered(bytes) = outgoing else {
        return ChatRequestNeeds {
            needs_vision: false,
            needs_tools: false,
            est_tokens: 0,
        };
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return ChatRequestNeeds {
            needs_vision: false,
            needs_tools: false,
            est_tokens: 0,
        };
    };
    let mut needs_vision = false;
    let mut total_chars: usize = 0;
    if let Some(msgs) = val.get("messages").and_then(serde_json::Value::as_array) {
        for m in msgs {
            match m.get("content") {
                Some(serde_json::Value::String(text)) => {
                    total_chars = total_chars.saturating_add(text.len());
                }
                Some(serde_json::Value::Array(parts)) => {
                    for part in parts {
                        let ty = part
                            .get("type")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        if matches!(ty, "image_url" | "input_image" | "image" | "input_audio")
                            || part.get("image_url").is_some()
                        {
                            needs_vision = true;
                        }
                        if let Some(text) = part.get("text").and_then(serde_json::Value::as_str) {
                            total_chars = total_chars.saturating_add(text.len());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let needs_tools = val
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|a| !a.is_empty())
        || val
            .get("functions")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|a| !a.is_empty());
    let max_out = val
        .get("max_completion_tokens")
        .or_else(|| val.get("max_tokens"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    // Conservative token estimate (~3 chars/token) + requested output budget.
    let est_prompt = u32::try_from(total_chars.div_ceil(3)).unwrap_or(u32::MAX);
    let est_tokens = est_prompt.saturating_add(max_out);
    ChatRequestNeeds {
        needs_vision,
        needs_tools,
        est_tokens,
    }
}

fn check_capability_mismatch(
    needs: &ChatRequestNeeds,
    caps: &crate::ModelRuntimeCaps,
) -> Option<&'static str> {
    if needs.needs_vision && caps.effective_has_vision() != Some(true) {
        return Some("vision_unsupported");
    }
    // R2-H1: fail closed whenever tool support is unknown or false.
    if needs.needs_tools && caps.supports_tools != Some(true) {
        return Some("tools_unsupported");
    }
    // R2-H1: fail closed whenever effective ctx_size is unknown or exceeded.
    if caps
        .effective_ctx_size()
        .is_none_or(|ctx| needs.est_tokens > ctx)
    {
        return Some("context_exceeded");
    }
    None
}

/// M2: Normalize OpenRouter/Hermes `reasoning: {enabled, effort}` into top-level `reasoning_effort`.
/// - A non-empty top-level `reasoning_effort` string takes precedence, and any conflicting nested
///   `reasoning` key is removed so upstream cannot let it override the mapped effort.
/// - A `null` or empty/whitespace `reasoning_effort` does NOT shadow `reasoning`; it is removed
///   before normalizing `reasoning`.
///
/// Returns `true` if `body` was modified.
fn normalize_reasoning_object(body: &mut serde_json::Value) -> bool {
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    let has_effective_top = obj
        .get("reasoning_effort")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if has_effective_top {
        return obj.remove("reasoning").is_some();
    }
    let mut mutated = false;
    if obj.contains_key("reasoning_effort") {
        obj.remove("reasoning_effort");
        mutated = true;
    }
    let Some(reasoning_val) = obj.get("reasoning").and_then(serde_json::Value::as_object) else {
        return mutated;
    };
    let enabled = reasoning_val
        .get("enabled")
        .and_then(serde_json::Value::as_bool);
    let effort = reasoning_val
        .get("effort")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let normalized = if enabled == Some(false) {
        Some("none".to_owned())
    } else {
        effort
    };
    obj.remove("reasoning");
    mutated = true;
    if let Some(lvl) = normalized {
        obj.insert(
            "reasoning_effort".to_owned(),
            serde_json::Value::String(lvl),
        );
    }
    mutated
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod trailer_tests {
    use super::*;
    use http_body_util::{BodyExt, StreamBody};

    async fn fetch_incoming_with_trailer() -> Incoming {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let svc = hyper::service::service_fn(|_req: hyper::Request<Incoming>| async move {
                let (tx, rx) =
                    tokio::sync::mpsc::channel::<Result<Frame<Bytes>, std::io::Error>>(4);
                tokio::spawn(async move {
                    let _ = tx.send(Ok(Frame::data(Bytes::from_static(b"hello")))).await;
                    let mut tr = HeaderMap::new();
                    tr.insert(
                        crate::prefill_policy::NO_PERSIST_HEADER,
                        axum::http::HeaderValue::from_static("1"),
                    );
                    tr.insert("x-keep", axum::http::HeaderValue::from_static("ok"));
                    let _ = tx.send(Ok(Frame::trailers(tr))).await;
                });
                let st = futures_util::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|item| (item, rx))
                });
                Ok::<_, std::convert::Infallible>(
                    axum::http::Response::builder()
                        .status(200)
                        .header("trailer", "x-noevia-no-persist, x-keep")
                        .body(StreamBody::new(st))
                        .unwrap(),
                )
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                .await;
        });
        let client =
            hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
                .build_http::<Body>();
        let req = axum::http::Request::builder()
            .uri(format!("http://{addr}/test"))
            .header("te", "trailers")
            .body(Body::empty())
            .unwrap();
        client.request(req).await.unwrap().into_body()
    }

    #[test]
    fn strip_no_persist_from_frame_removes_only_no_persist_trailer() {
        let mut tr = HeaderMap::new();
        tr.insert(
            crate::prefill_policy::NO_PERSIST_HEADER,
            axum::http::HeaderValue::from_static("1"),
        );
        tr.insert("x-keep", axum::http::HeaderValue::from_static("ok"));
        let mut frame = Frame::trailers(tr);
        strip_no_persist_from_frame(&mut frame);
        let after = frame.trailers_ref().unwrap();
        assert!(after
            .get(crate::prefill_policy::NO_PERSIST_HEADER)
            .is_none());
        assert_eq!(
            after.get("x-keep").and_then(|v| v.to_str().ok()),
            Some("ok")
        );
    }

    #[tokio::test]
    async fn guarded_and_proxy_body_strip_no_persist_trailer_and_preserve_when_off() {
        let mut body_on = ProxyBody {
            inner: fetch_incoming_with_trailer().await,
            strip_no_persist: true,
            _slot_lease: None,
            _eof_watch: None,
        };
        let mut saw_keep = false;
        while let Some(Ok(frame)) = body_on.frame().await {
            if let Some(tr) = frame.trailers_ref() {
                assert!(tr.get(crate::prefill_policy::NO_PERSIST_HEADER).is_none());
                if tr.get("x-keep").and_then(|v| v.to_str().ok()) == Some("ok") {
                    saw_keep = true;
                }
            }
        }
        assert!(saw_keep);

        let mut body_off = ProxyBody {
            inner: fetch_incoming_with_trailer().await,
            strip_no_persist: false,
            _slot_lease: None,
            _eof_watch: None,
        };
        let mut saw_np_off = false;
        while let Some(Ok(frame)) = body_off.frame().await {
            if let Some(tr) = frame.trailers_ref() {
                if tr
                    .get(crate::prefill_policy::NO_PERSIST_HEADER)
                    .and_then(|v| v.to_str().ok())
                    == Some("1")
                {
                    saw_np_off = true;
                }
            }
        }
        assert!(saw_np_off);

        let mut g_on = GuardedBody {
            inner: Some(fetch_incoming_with_trailer().await),
            scanner: None,
            stats_scanner: None,
            first_token_seen: false,
            decode_budget: None,
            tail: None,
            tail_sent: false,
            trailing_newlines: 2,
            strips: false,
            late: None,
            late_waited: false,
            strip_no_persist: true,
            guard: None,
        };
        let mut saw_keep_g = false;
        while let Some(Ok(frame)) = g_on.frame().await {
            if let Some(tr) = frame.trailers_ref() {
                assert!(tr.get(crate::prefill_policy::NO_PERSIST_HEADER).is_none());
                if tr.get("x-keep").and_then(|v| v.to_str().ok()) == Some("ok") {
                    saw_keep_g = true;
                }
            }
        }
        assert!(saw_keep_g);

        let mut g_off = GuardedBody {
            inner: Some(fetch_incoming_with_trailer().await),
            scanner: None,
            stats_scanner: None,
            first_token_seen: false,
            decode_budget: None,
            tail: None,
            tail_sent: false,
            trailing_newlines: 2,
            strips: false,
            late: None,
            late_waited: false,
            strip_no_persist: false,
            guard: None,
        };
        let mut saw_np_g_off = false;
        while let Some(Ok(frame)) = g_off.frame().await {
            if let Some(tr) = frame.trailers_ref() {
                if tr
                    .get(crate::prefill_policy::NO_PERSIST_HEADER)
                    .and_then(|v| v.to_str().ok())
                    == Some("1")
                {
                    saw_np_g_off = true;
                }
            }
        }
        assert!(saw_np_g_off);
    }

    async fn fetch_gated_sse_incoming(release: std::sync::Arc<tokio::sync::Notify>) -> Incoming {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let svc = hyper::service::service_fn(move |_req: hyper::Request<Incoming>| {
                let release = std::sync::Arc::clone(&release);
                async move {
                    let (tx, rx) =
                        tokio::sync::mpsc::channel::<Result<Frame<Bytes>, std::io::Error>>(4);
                    tokio::spawn(async move {
                        let _ = tx
                            .send(Ok(Frame::data(Bytes::from_static(
                                b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
                            ))))
                            .await;
                        release.notified().await;
                        let _ = tx
                            .send(Ok(Frame::data(Bytes::from_static(b"data: [DONE]\n\n"))))
                            .await;
                    });
                    let st = futures_util::stream::unfold(rx, |mut rx| async move {
                        rx.recv().await.map(|item| (item, rx))
                    });
                    Ok::<_, std::convert::Infallible>(
                        axum::http::Response::builder()
                            .status(200)
                            .header("content-type", "text/event-stream")
                            .body(StreamBody::new(st))
                            .unwrap(),
                    )
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                .await;
        });
        let client =
            hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
                .build_http::<Body>();
        let req = axum::http::Request::builder()
            .uri(format!("http://{addr}/v1/chat/completions"))
            .body(Body::empty())
            .unwrap();
        client.request(req).await.unwrap().into_body()
    }

    fn test_gate_with_slots(upstream: String) -> Arc<Gate> {
        let mut cfg = crate::GateConfig::defaults("127.0.0.1:0".parse().unwrap(), upstream);
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
        cfg.lane_slot_map = crate::prefill_policy::LaneSlotMap::default_map();
        cfg.user_token = Some("synthetic-user-secret".into());
        let gate = Gate::new(cfg);
        {
            let mut inner = gate.lock();
            inner
                .model_caps
                .entry("route-chat".to_owned())
                .or_default()
                .props_total_slots = Some(2);
        }
        gate
    }

    #[tokio::test]
    async fn proxy_body_holds_slot_lease_until_stream_completes_or_drops() {
        let gate = test_gate_with_slots("http://127.0.0.1:1".to_owned());

        for strip in [false, true] {
            let release = Arc::new(tokio::sync::Notify::new());
            let incoming = fetch_gated_sse_incoming(Arc::clone(&release)).await;
            let (dec, lease) =
                gate.reserve_slot("route-chat", crate::prefill_policy::AffinityLane::User);
            assert_eq!(dec.assigned, Some(0));
            assert_eq!(gate.slot_busy_count("route-chat", 0), 1);

            let upstream = axum::http::Response::builder()
                .status(200)
                .header("content-type", "text/event-stream")
                .body(incoming)
                .unwrap();
            let mut resp = respond_with(upstream, None, strip, lease, None);
            // Lease must STILL be held after headers arrive (body not yet polled).
            assert_eq!(
                gate.slot_busy_count("route-chat", 0),
                1,
                "strip={strip}: lease dropped at headers"
            );
            // Read first chunk while stream remains open.
            let first = resp.body_mut().frame().await.unwrap().unwrap();
            assert!(first.data_ref().is_some());
            assert_eq!(
                gate.slot_busy_count("route-chat", 0),
                1,
                "strip={strip}: lease dropped before EOF"
            );
            // Second user request must observe slot 0 as busy.
            let (dec_busy, lease_busy) =
                gate.reserve_slot("route-chat", crate::prefill_policy::AffinityLane::User);
            assert_eq!(dec_busy.assigned, None);
            assert!(lease_busy.is_none());

            // Release stream and drain to EOF; lease must now release cleanly.
            release.notify_one();
            while let Some(Ok(_)) = resp.body_mut().frame().await {}
            drop(resp);
            assert_eq!(
                gate.slot_busy_count("route-chat", 0),
                0,
                "strip={strip}: lease leaked after EOF"
            );
        }

        // Mid-stream drop must also release the lease immediately.
        let release = Arc::new(tokio::sync::Notify::new());
        let incoming = fetch_gated_sse_incoming(Arc::clone(&release)).await;
        let (_dec, lease) =
            gate.reserve_slot("route-chat", crate::prefill_policy::AffinityLane::User);
        let upstream = axum::http::Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(incoming)
            .unwrap();
        let resp = respond_with(upstream, None, false, lease, None);
        assert_eq!(gate.slot_busy_count("route-chat", 0), 1);
        drop(resp);
        assert_eq!(gate.slot_busy_count("route-chat", 0), 0);
    }

    #[tokio::test]
    async fn send_model_request_arrival_pass_holds_slot_lease_across_stream() {
        let release = Arc::new(tokio::sync::Notify::new());
        let release_srv = Arc::clone(&release);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let release_conn = Arc::clone(&release_srv);
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                        let release_req = Arc::clone(&release_conn);
                        async move {
                            if req.uri().path() == "/props" {
                                return Ok::<_, std::convert::Infallible>(
                                    axum::http::Response::builder()
                                        .status(200)
                                        .header("content-type", "application/json")
                                        .body(BoxBody::new(
                                            http_body_util::Full::new(Bytes::from_static(
                                                br#"{"total_slots":2,"default_generation_settings":{"n_ctx":4096}}"#,
                                            ))
                                            .map_err(|_| unreachable!()),
                                        ))
                                        .unwrap(),
                                );
                            }
                            let (tx, rx) = tokio::sync::mpsc::channel::<
                                Result<Frame<Bytes>, std::io::Error>,
                            >(4);
                            tokio::spawn(async move {
                                let _ = tx
                                    .send(Ok(Frame::data(Bytes::from_static(
                                        b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
                                    ))))
                                    .await;
                                release_req.notified().await;
                                let _ = tx
                                    .send(Ok(Frame::data(Bytes::from_static(b"data: [DONE]\n\n"))))
                                    .await;
                            });
                            let st = futures_util::stream::unfold(rx, |mut rx| async move {
                                rx.recv().await.map(|item| (item, rx))
                            });
                            Ok(axum::http::Response::builder()
                                .status(200)
                                .header("content-type", "text/event-stream")
                                .body(BoxBody::new(StreamBody::new(st)))
                                .unwrap())
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                        .await;
                });
            }
        });

        let gate = test_gate_with_slots(format!("http://{addr}"));
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions?autoload=false")
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", "synthetic-user-secret")
            .body(Body::empty())
            .unwrap();
        let (parts, _) = req.into_parts();
        let body = Bytes::from_static(
            br#"{"model":"route-chat","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        );
        let mut resp = send_model_request(
            &gate,
            &parts,
            "/v1/chat/completions",
            "route-chat",
            crate::queue::Lane::User,
            None,
            Outgoing::Buffered(body),
            None, // Arrival::Pass
            None,
            None,
        )
        .await;
        assert_eq!(resp.status(), 200);
        // First SSE chunk arrived, stream still open: slot 0 must be held busy.
        let _ = resp.body_mut().frame().await.unwrap().unwrap();
        assert_eq!(gate.slot_busy_count("route-chat", 0), 1);
        let (dec_busy, _) =
            gate.reserve_slot("route-chat", crate::prefill_policy::AffinityLane::User);
        assert_eq!(dec_busy.assigned, None);

        // Complete stream; slot 0 must be free again.
        release.notify_one();
        while let Some(Ok(_)) = resp.body_mut().frame().await {}
        drop(resp);
        assert_eq!(gate.slot_busy_count("route-chat", 0), 0);
        let (dec_free, lease_free) =
            gate.reserve_slot("route-chat", crate::prefill_policy::AffinityLane::User);
        assert_eq!(dec_free.assigned, Some(0));
        drop(lease_free);
    }

    #[tokio::test]
    #[allow(clippy::expect_used, clippy::panic)]
    async fn send_model_request_client_drop_releases_slot_lease_and_logs_phase() {
        let pre_arrived = Arc::new(tokio::sync::Notify::new());
        let pre_arrived_srv = Arc::clone(&pre_arrived);
        let sse_sent = Arc::new(tokio::sync::Notify::new());
        let sse_sent_srv = Arc::clone(&sse_sent);
        let mode = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mode_srv = Arc::clone(&mode);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let cur_mode = mode_srv.load(std::sync::atomic::Ordering::SeqCst);
                let pre_arrived_srv = Arc::clone(&pre_arrived_srv);
                let sse_sent_srv = Arc::clone(&sse_sent_srv);
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req_head = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
                    if req_head.starts_with("GET /props") {
                        let body =
                            br#"{"total_slots":2,"default_generation_settings":{"n_ctx":4096}}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.write_all(body).await;
                        let _ = sock.flush().await;
                        return;
                    }
                    if cur_mode == 0 {
                        pre_arrived_srv.notify_one();
                    } else {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                            )
                            .await;
                        let _ = sock.flush().await;
                        sse_sent_srv.notify_one();
                    }
                    let mut drain = [0u8; 64];
                    while let Ok(n) = sock.read(&mut drain).await {
                        if n == 0 {
                            break;
                        }
                    }
                });
            }
        });

        let logs: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::default();
        let logs_sink = Arc::clone(&logs);
        let mut cfg =
            crate::GateConfig::defaults("127.0.0.1:0".parse().unwrap(), format!("http://{addr}"));
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
        cfg.lane_slot_map = crate::prefill_policy::LaneSlotMap::default_map();
        cfg.user_token = Some("synthetic-user-secret".into());
        cfg.log_sink = Some(Arc::new(move |val| {
            logs_sink.lock().unwrap().push(val.clone());
        }));
        let gate = Gate::new(cfg);
        {
            let mut inner = gate.lock();
            inner
                .model_caps
                .entry("route-chat".to_owned())
                .or_default()
                .props_total_slots = Some(2);
            let listing = inference_admission::parse_listing(
                br#"{"data":[{"id":"route-chat","aliases":[],"status":{"value":"loaded","args":["--ctx-size","4096"]}}]}"#,
            )
            .unwrap();
            inner.sched.observe(listing);
        }

        // Case 1: client drops before response headers arrive -> phase = await_headers.
        let ticket_pre = gate.with(|inner, now| {
            inner.sched.arrive_meta(
                now,
                "route-chat",
                inference_admission::WaitKind::Request,
                None,
                1000,
                None,
                inference_admission::ArrivalMeta::default(),
            )
        });
        let inference_admission::Arrival::Admitted(inference_admission::Admission::Request(t1)) =
            ticket_pre
        else {
            panic!("expected admitted request 1");
        };
        let guard1 = crate::InflightGuard::new(Arc::clone(&gate), t1)
            .with_client("drop-pre".to_owned(), crate::ClientSource::Header);
        let req1 = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", "synthetic-user-secret")
            .body(Body::empty())
            .unwrap();
        let (parts, _) = req1.into_parts();
        let body = Bytes::from_static(
            br#"{"model":"route-chat","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        );
        {
            let fut = send_model_request(
                &gate,
                &parts,
                "/v1/chat/completions",
                "route-chat",
                crate::queue::Lane::User,
                None,
                Outgoing::Buffered(body),
                Some(guard1),
                None,
                None,
            );
            tokio::pin!(fut);
            tokio::select! {
                _ = &mut fut => panic!("silent upstream unexpectedly answered"),
                _ = pre_arrived.notified() => {}
            }
            assert_eq!(gate.slot_busy_count("route-chat", 0), 1);
        }
        assert_eq!(gate.slot_busy_count("route-chat", 0), 0);

        // Case 2: client drops after SSE headers (zero chunks) -> phase = streaming.
        mode.store(1, std::sync::atomic::Ordering::SeqCst);
        let ticket_sse = gate.with(|inner, now| {
            inner.sched.arrive_meta(
                now,
                "route-chat",
                inference_admission::WaitKind::Request,
                None,
                1000,
                None,
                inference_admission::ArrivalMeta::default(),
            )
        });
        let inference_admission::Arrival::Admitted(inference_admission::Admission::Request(t2)) =
            ticket_sse
        else {
            panic!("expected admitted request 2");
        };
        let guard2 = crate::InflightGuard::new(Arc::clone(&gate), t2)
            .with_client("drop-sse".to_owned(), crate::ClientSource::Header);
        let req2 = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("x-noevia-class", "user")
            .header("x-noevia-class-token", "synthetic-user-secret")
            .body(Body::empty())
            .unwrap();
        let (parts2, _) = req2.into_parts();
        let body2 = Bytes::from_static(
            br#"{"model":"route-chat","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        );
        let resp = send_model_request(
            &gate,
            &parts2,
            "/v1/chat/completions",
            "route-chat",
            crate::queue::Lane::User,
            None,
            Outgoing::Buffered(body2),
            Some(guard2),
            None,
            None,
        )
        .await;
        assert_eq!(resp.status(), 200);
        sse_sent.notified().await;
        assert_eq!(gate.slot_busy_count("route-chat", 0), 1);
        drop(resp);
        assert_eq!(gate.slot_busy_count("route-chat", 0), 0);

        srv.abort();

        let captured = logs.lock().unwrap();
        let cg_pre = captured
            .iter()
            .find(|e| e["event"] == "gate.client_gone" && e["client"] == "drop-pre")
            .expect("expected gate.client_gone for pre-header drop");
        assert_eq!(cg_pre["phase"], "await_headers");
        assert!(cg_pre["elapsed_ms"].is_u64());
        assert_eq!(cg_pre["client_source"], "header");

        let done_pre = captured
            .iter()
            .find(|e| e["event"] == "gate.done" && e["client"] == "drop-pre")
            .expect("expected gate.done for pre-header drop");
        assert_eq!(done_pre["finish"], "client_gone");
        assert_eq!(done_pre["client_gone"], true);
        assert_eq!(done_pre["client_source"], "header");

        let cg_sse = captured
            .iter()
            .find(|e| e["event"] == "gate.client_gone" && e["client"] == "drop-sse")
            .expect("expected gate.client_gone for post-SSE drop");
        assert_eq!(cg_sse["phase"], "streaming");
        assert!(cg_sse["elapsed_ms"].is_u64());
        assert_eq!(cg_sse["client_source"], "header");

        let done_sse = captured
            .iter()
            .find(|e| e["event"] == "gate.done" && e["client"] == "drop-sse")
            .expect("expected gate.done for post-SSE drop");
        assert_eq!(done_sse["finish"], "client_gone");
        assert_eq!(done_sse["client_gone"], true);
        assert_eq!(done_sse["client_source"], "header");
    }

    #[tokio::test]
    async fn respond_with_keeps_eof_watch_guard_alive_for_arrival_pass_proxy_body() {
        let handle = crate::eof_watch::EofWatchHandle::new();
        assert!(!handle.is_active());
        let release = Arc::new(tokio::sync::Notify::new());
        let incoming = fetch_gated_sse_incoming(Arc::clone(&release)).await;
        let upstream = axum::http::Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(incoming)
            .unwrap();
        let watch_guard = handle.enter();
        assert!(handle.is_active());
        let mut resp = respond_with(upstream, None, false, None, Some(watch_guard));
        // Must remain active past headers until the response body finishes or drops.
        assert!(handle.is_active());
        let first = resp.body_mut().frame().await.unwrap().unwrap();
        assert!(first.data_ref().is_some());
        assert!(handle.is_active());
        drop(resp);
        assert!(!handle.is_active());
    }

    type BoxBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod body_order_tests {
    use super::*;

    #[test]
    fn another_model_name_leaves_the_rest_as_it_came() {
        let body = Bytes::from_static(br#"{"tools":[{"b":1,"a":2}],"model":"asked","n":1.0}"#);
        let Ok(Outgoing::Buffered(sent)) = rewrite_body_model(Outgoing::Buffered(body), "real")
        else {
            unreachable!("a body with a model");
        };
        assert_eq!(
            sent,
            br#"{"tools":[{"b":1,"a":2}],"model":"real","n":1.0}"#.as_slice()
        );
    }

    #[test]
    fn a_removed_slot_key_leaves_the_rest_as_it_came() {
        let body = Bytes::from_static(br#"{"tools":[{"b":1,"a":2}],"id_slot":0,"prompt":"x"}"#);
        let sent = crate::prefill_policy::sanitize_buffered_json_slot_keys(body);
        assert_eq!(
            sent.unwrap_or_default(),
            br#"{"tools":[{"b":1,"a":2}],"prompt":"x"}"#.as_slice()
        );
    }

    #[test]
    fn strip_allow_pinned_unload_removes_key_for_true_and_false_and_preserves_absent() {
        for raw in [
            &br#"{"model":"other","allow_pinned_unload":true,"force":false}"#[..],
            &br#"{"model":"other","allow_pinned_unload":false,"force":false}"#[..],
        ] {
            let Ok(Outgoing::Buffered(sent)) =
                strip_allow_pinned_unload(Outgoing::Buffered(Bytes::copy_from_slice(raw)))
            else {
                unreachable!("buffered unload body");
            };
            assert_eq!(sent, br#"{"model":"other","force":false}"#.as_slice());
        }
        let untouched = Bytes::from_static(br#"{"model":"other","force":false}"#);
        let Ok(Outgoing::Buffered(sent)) =
            strip_allow_pinned_unload(Outgoing::Buffered(untouched.clone()))
        else {
            unreachable!("buffered unload body");
        };
        assert_eq!(sent, untouched);
    }

    #[test]
    fn sanitize_log_path_strips_query_controls_non_ascii_and_caps_length() {
        assert_eq!(
            sanitize_log_path("/slots?api_key=secret&x=1#frag"),
            "/slots"
        );
        assert_eq!(
            sanitize_log_path("/v1/bad\r\nInjected: yes\t\x00\x1f/path"),
            "/v1/badInjected: yes/path"
        );
        assert_eq!(sanitize_log_path("/v1/utf8-é-🚀/end"), "/v1/utf8--/end");
        let long = format!("/{}", "a".repeat(250));
        let sanitized = sanitize_log_path(&long);
        assert_eq!(sanitized.len(), MAX_LOG_PATH_BYTES);
        assert!(sanitized.starts_with("/aaa"));
    }
}
