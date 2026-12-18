//! Forwarding to the router: classification, admission, the bounded body read, and the response
//! body that keeps a generation counted in flight until it ends.

use crate::respond;
use crate::{
    admit_request, hold_from_headers, lease_from_headers, log, max_wait_from_headers, Gate,
    InflightGuard,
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
];

enum Outgoing {
    Buffered(Bytes),
    Streamed(Body),
}

pub(crate) async fn proxy(gate: Arc<Gate>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().map(str::to_owned);
    if !inference_admission::classify::valid_path(&path) {
        return refuse(&gate, Refusal::InvalidPath);
    }
    if !inference_admission::classify::allowed_method_path(parts.method.as_str(), &path) {
        return refuse(&gate, Refusal::PathNotAllowed);
    }
    // noevia#4178: in strict mode, reject unauthenticated POST/DELETE and download endpoints
    // before buffering any request body so unauthenticated callers cannot consume gate buffers.
    // Model downloads (`POST /models`, `GET|HEAD /models/sse`) require the admin token only.
    if gate.cfg.require_token {
        let download_endpoint =
            (parts.method == Method::POST && path == "/models") || path == "/models/sse";
        if download_endpoint {
            if !gate.admin(&parts.headers) {
                return refuse(&gate, Refusal::TokenRequired);
            }
        } else if matches!(parts.method, Method::POST | Method::DELETE)
            && !gate.has_valid_token(&parts.headers)
        {
            return refuse(&gate, Refusal::TokenRequired);
        }
    }
    let buffered = matches!(parts.method, Method::POST | Method::PUT | Method::PATCH);
    let (outgoing, permit) = if buffered {
        match read_body(&gate, body, &parts.headers).await {
            Ok((bytes, permit)) => (Outgoing::Buffered(bytes), permit),
            Err(refusal) => return refuse(&gate, refusal),
        }
    } else {
        (Outgoing::Streamed(body), None)
    };
    let body_bytes = match &outgoing {
        Outgoing::Buffered(bytes) => Some(bytes.as_ref()),
        Outgoing::Streamed(_) => None,
    };
    let body_kib = body_bytes.map_or(0, |b| b.len().div_ceil(gate.buffer_unit));
    let class = classify(parts.method.as_str(), &path, query.as_deref(), body_bytes);
    if let Class::Invalid(refusal) = class {
        return refuse(&gate, refusal);
    }
    if gate.cfg.require_token {
        let authorized = match &class {
            Class::Download { .. } => gate.admin(&parts.headers),
            Class::Model { .. }
            | Class::Resume { .. }
            | Class::Stop { .. }
            | Class::Unload { .. }
            | Class::Reload => gate.has_valid_token(&parts.headers),
            Class::Passthrough | Class::Invalid(_) => true,
        };
        if !authorized {
            return refuse(&gate, Refusal::TokenRequired);
        }
    }
    // The maintenance hold the request carries (its holder's work), checked for every class that
    // the hold affects.
    let by_hold = match &class {
        Class::Model { .. } | Class::Unload { .. } | Class::Reload => {
            match hold_from_headers(&gate, &parts.headers) {
                Ok(by_hold) => by_hold,
                Err(refusal) => return refuse(&gate, refusal),
            }
        }
        _ => None,
    };
    match class {
        Class::Invalid(refusal) => refuse(&gate, refusal),
        Class::Passthrough => send(&gate, &parts, outgoing, None, permit).await,
        Class::Download { model } => {
            // Rebuild a canonical `{"model":...}` body so no extra fields can ever reach the router.
            let Ok(canonical) = serde_json::to_vec(&serde_json::json!({ "model": model })) else {
                return refuse(&gate, Refusal::InvalidJson);
            };
            send(
                &gate,
                &parts,
                Outgoing::Buffered(Bytes::from(canonical)),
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
            let lease = match lease_from_headers(&gate, &parts.headers) {
                Ok(lease) => lease,
                Err(refusal) => return refuse(&gate, refusal),
            };
            let max_wait = match max_wait_from_headers(&gate, &parts.headers) {
                Ok(wait) => wait,
                Err(refusal) => return refuse(&gate, refusal),
            };
            let lane = crate::queue::lane_of_request(&gate, &parts.headers);
            let meta = crate::queue::meta_for(&gate, &parts.headers, lane);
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
            // Binding owner rule: automated/background callers (non-user, non-Hermes, non-hold)
            // must never load a side model or evict the active GPU model. Exempt/resident models
            // pass through; otherwise reroute to the already-loaded GPU model without autoload,
            // or refuse with 409 AutomatedLoadDenied when no GPU model is loaded.
            let automated_no_load = gate.cfg.automated_no_load
                && by_hold.is_none()
                && autoload
                && !matches!(
                    lane,
                    crate::queue::Lane::User | crate::queue::Lane::HermesAgent
                )
                && (matches!(
                    lane,
                    crate::queue::Lane::Agent | crate::queue::Lane::Unproven
                ) || meta.class == inference_admission::Priority::Background);
            if automated_no_load {
                let (is_exempt, canon_req, active_gpu) = gate.with(|inner, _| {
                    let canon = inner.sched.canon(&model);
                    let exempt = inner.sched.exempt(&canon);
                    let active = inner
                        .sched
                        .holder()
                        .or_else(|| inner.sched.switch_model())
                        .map(str::to_owned);
                    (exempt, canon, active)
                });
                if !is_exempt {
                    let Some(active) = active_gpu else {
                        gate.emit_log(
                            "gate.automated_load_denied",
                            &[
                                ("requested", model.as_str().into()),
                                ("lane", lane.label().into()),
                                ("class", meta.class.as_str().into()),
                            ],
                        );
                        return refuse(&gate, Refusal::AutomatedLoadDenied);
                    };
                    if canon_req != active {
                        let Ok(rewritten) = rewrite_body_model(outgoing, &active) else {
                            return refuse(&gate, Refusal::AutomatedLoadDenied);
                        };
                        outgoing = rewritten;
                        gate.emit_log(
                            "gate.automated_reroute",
                            &[
                                ("requested", model.as_str().into()),
                                ("routed_to", active.as_str().into()),
                                ("lane", lane.label().into()),
                                ("class", meta.class.as_str().into()),
                            ],
                        );
                        model = active;
                    }
                    autoload = false;
                }
            }
            match admit_request(
                &gate, &model, autoload, lease, max_wait, body_kib, by_hold, meta,
            )
            .await
            {
                Ok(Some(mut guard)) => {
                    // A session request: the router maps its conversation id to the model and
                    // may keep generating for a resume after the client leaves.
                    if let Some(conv_id) = conversation_id(&parts.headers) {
                        if let Some(model) = guard.model().map(str::to_owned) {
                            gate.lock().sessions.remember(&conv_id, &model);
                        }
                        guard.set_session(conv_id);
                    }
                    send_model_request(&gate, &parts, &path, &model, outgoing, Some(guard), permit)
                        .await
                }
                Ok(None) => {
                    // Fail closed: an automated request that reached Arrival::Pass (e.g. model
                    // unloaded mid-flight) must never forward to upstream where autoload could fire.
                    if automated_no_load && !autoload {
                        return refuse(&gate, Refusal::AutomatedLoadDenied);
                    }
                    send_model_request(&gate, &parts, &path, &model, outgoing, None, permit).await
                }
                Err(refusal) => refuse(&gate, refusal),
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
            let guard = ticket.map(|ticket| {
                let mut guard = InflightGuard::new(Arc::clone(&gate), ticket);
                if let Some(conv_id) = conv_id {
                    guard.set_resume_of(conv_id);
                }
                guard
            });
            send(&gate, &parts, outgoing, guard, permit).await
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
                    respond_with(upstream, None)
                }
                Err(refusal) => refuse(&gate, refusal),
            }
        }
        Class::Unload { model, force, .. } => {
            let admin = gate.admin(&parts.headers);
            if force && !admin {
                log(
                    "gate.unload_refused",
                    &[
                        ("model", model.as_str().into()),
                        ("code", Refusal::AdminRequired.code().into()),
                    ],
                );
                return refuse(&gate, Refusal::AdminRequired);
            }
            let canonical = gate.lock().sched.canon(&model);
            let allowed =
                gate.with(|inner, now| inner.sched.admin_unload_by(now, &model, force, by_hold));
            if let Err(refusal) = allowed {
                log(
                    "gate.unload_refused",
                    &[
                        ("model", canonical.as_str().into()),
                        ("code", refusal.code().into()),
                        ("client", crate::client_label(&parts.headers).into()),
                    ],
                );
                return respond::refusal(refusal);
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
                task_gate.effort_caps.invalidate(&canonical);
                task_gate.with(|inner, now| inner.sched.unload_result(now, &canonical, outcome));
                task_gate.kick();
                let response = match answer {
                    Ok(upstream) => respond_with(upstream, None),
                    Err(refusal) => refuse(&task_gate, refusal),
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
                return respond::refusal(refusal);
            }
            gate.effort_caps.clear();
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
                    Ok(upstream) => buffer_response(upstream, timeout).await,
                    Err(refusal) => refuse(&task_gate, refusal),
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
async fn buffer_response(upstream: axum::http::Response<Incoming>, limit: Duration) -> Response {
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
        if forwardable(name, &listed) && name != "content-length" {
            response.headers_mut().append(name.clone(), value.clone());
        }
    }
    response
}

fn refuse(gate: &Arc<Gate>, refusal: Refusal) -> Response {
    gate.count_refusal(refusal);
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

async fn send_model_request(
    gate: &Arc<Gate>,
    parts: &Parts,
    path: &str,
    model: &str,
    outgoing: Outgoing,
    guard: Option<InflightGuard>,
    permit: Option<OwnedSemaphorePermit>,
) -> Response {
    use axum::http::HeaderValue;
    use chat_template_caps::reasoning_effort::{
        clamp_without_caps, rewrite_top_level_effort, EffortCaps, MappedEffort, EFFORT_HEADER,
        MAX_ERROR_SNIFF,
    };

    if !path.ends_with("/chat/completions") {
        return send(gate, parts, outgoing, guard, permit).await;
    }
    let Outgoing::Buffered(raw_bytes) = outgoing else {
        return send(gate, parts, outgoing, guard, permit).await;
    };
    let Ok(mut body_val) = serde_json::from_slice::<serde_json::Value>(&raw_bytes) else {
        return send(gate, parts, Outgoing::Buffered(raw_bytes), guard, permit).await;
    };
    // Normalize OpenRouter/Hermes `reasoning: {enabled, effort}` object into top-level
    // `reasoning_effort` so llama-server and the capability mapper honour it identically.
    normalize_reasoning_object(&mut body_val);
    let Some(requested_effort) = body_val
        .get("reasoning_effort")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
    else {
        return send(gate, parts, Outgoing::Buffered(raw_bytes), guard, permit).await;
    };

    let allow_above_high = gate.admin(&parts.headers);
    let canon = gate.canon_model(model);
    let caps = gate.fetch_effort_caps(&canon).await;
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

    // When the caller asks for reasoning_effort "none"/"off" on a template without
    // `enable_thinking` (e.g. Mistral 5 / NemoChonk whose /props does not list "none" in
    // rejected), enforce `reasoning_budget_tokens: 0` so llama-server skips hidden reasoning
    // instead of falling back to the template default ("high").
    let requested_is_off = matches!(
        requested_effort.trim().to_ascii_lowercase().as_str(),
        "none" | "off"
    );
    if !thinking_disabled && requested_is_off {
        if let Some(obj) = body_val.as_object_mut() {
            if !obj.contains_key("reasoning_budget_tokens")
                && !obj.contains_key("thinking_budget_tokens")
            {
                obj.insert(
                    "reasoning_budget_tokens".to_owned(),
                    serde_json::Value::Number(0.into()),
                );
            }
        }
    }

    // Apply configured small reasoning token budget when effective effort is "low" and caller
    // did not explicitly supply a reasoning/thinking token budget.
    if !thinking_disabled && effective_requested == "low" {
        if let Some(budget) = gate.cfg.low_reasoning_budget_tokens {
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
    }

    let send_bytes = match serde_json::to_vec(&body_val) {
        Ok(v) => Bytes::from(v),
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
        Err(refusal) => return refuse(gate, refusal),
    };

    let mut final_resp = if can_retry_400 && upstream.status() == StatusCode::BAD_REQUEST {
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
            let parsed_caps = merged_caps;
            if let Some(rw) =
                rewrite_top_level_effort(&mut body_val, &parsed_caps, allow_above_high)
            {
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
            let retry_bytes = match serde_json::to_vec(&body_val) {
                Ok(v) => Bytes::from(v),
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
                Ok(u2) => respond_with(u2, guard),
                Err(refusal) => refuse(gate, refusal),
            }
        } else {
            let mut resp = Response::new(Body::from(err_bytes));
            *resp.status_mut() = up_parts.status;
            let listed = connection_listed(&up_parts.headers);
            for (name, value) in &up_parts.headers {
                if forwardable(name, &listed) && name != "content-length" {
                    resp.headers_mut().append(name.clone(), value.clone());
                }
            }
            resp
        }
    } else {
        respond_with(upstream, guard)
    };

    if let Some(hdr) = effort_header {
        if let Ok(val) = HeaderValue::from_str(&hdr) {
            final_resp
                .headers_mut()
                .insert(HeaderName::from_static(EFFORT_HEADER), val);
        }
    }
    final_resp
}

async fn send(
    gate: &Arc<Gate>,
    parts: &Parts,
    outgoing: Outgoing,
    guard: Option<InflightGuard>,
    permit: Option<OwnedSemaphorePermit>,
) -> Response {
    match forward(gate, parts, outgoing, permit, gate.cfg.header_timeout).await {
        Ok(upstream) => respond_with(upstream, guard),
        Err(refusal) => refuse(gate, refusal),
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
            // `expect` itself; neither is passed on.
            let skip = !forwardable(name, &listed)
                || GATE_HEADERS.contains(&name.as_str())
                || name == "host"
                || name == "content-length"
                || name == "expect";
            if !skip {
                headers.append(name.clone(), value.clone());
            }
        }
    }
    let body = match outgoing {
        Outgoing::Buffered(bytes) => Body::from(bytes),
        Outgoing::Streamed(body) => body,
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
    let body = match guard {
        Some(guard) => Body::new(GuardedBody {
            inner: up_body,
            scanner: event_stream.then(crate::queue::TokenScanner::default),
            guard: Some(guard),
        }),
        None => Body::new(up_body),
    };
    let mut response = Response::new(body);
    *response.status_mut() = up_parts.status;
    let listed = connection_listed(&up_parts.headers);
    for (name, value) in &up_parts.headers {
        if forwardable(name, &listed) {
            response.headers_mut().append(name.clone(), value.clone());
        }
    }
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        return respond::empty(StatusCode::BAD_GATEWAY);
    }
    response
}

/// The router's response body; the request counts as in flight until it ends or is dropped
/// (the client went away, which also closes the router connection and stops the generation).
struct GuardedBody {
    inner: Incoming,
    /// Reads the event stream for the first real answer token; `None` once seen (or never needed).
    scanner: Option<crate::queue::TokenScanner>,
    guard: Option<InflightGuard>,
}

impl HttpBody for GuardedBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let poll = Pin::new(&mut self.inner).poll_frame(cx);
        if let (Some(scanner), Poll::Ready(Some(Ok(frame)))) = (self.scanner.as_mut(), &poll) {
            if frame.data_ref().is_some_and(|d| scanner.feed(d)) {
                self.scanner = None;
                if let Some(guard) = self.guard.as_mut() {
                    guard.mark_streaming();
                }
            }
        }
        match &poll {
            Poll::Ready(None) => {
                if let Some(mut guard) = self.guard.take() {
                    guard.complete();
                }
            }
            Poll::Ready(Some(Err(_))) => {
                self.guard.take();
            }
            _ => {}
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
    let encoded = serde_json::to_vec(&val).map_err(|_| ())?;
    Ok(Outgoing::Buffered(Bytes::from(encoded)))
}

/// Normalize OpenRouter/Hermes `reasoning: {enabled, effort}` into top-level `reasoning_effort`
/// when `reasoning_effort` is absent, removing the nested `reasoning` object so upstream
/// llama-server cannot ignore it.
fn normalize_reasoning_object(body: &mut serde_json::Value) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    if obj.contains_key("reasoning_effort") {
        return;
    }
    let Some(reasoning_val) = obj.get("reasoning").and_then(serde_json::Value::as_object) else {
        return;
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
    if let Some(lvl) = normalized {
        obj.insert(
            "reasoning_effort".to_owned(),
            serde_json::Value::String(lvl),
        );
        obj.remove("reasoning");
    }
}
