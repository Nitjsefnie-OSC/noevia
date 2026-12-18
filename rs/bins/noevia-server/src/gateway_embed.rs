//! `POST /v1/embeddings` of the inbound gateway (plan step D): OpenAI-shaped, stateless, through the same
//! embedding client the app's own searches use (`chat_framing_suggest_native::embed_texts`), which yields to
//! foreground work and refuses while a model swap holds the engine.
//!
//! `model` is `embed` (the account-independent embedding role; the real model name never leaves). `input` is a
//! string or an array of strings, bounded; token arrays are refused. `encoding_format` is `float` (default) or
//! `base64`; `dimensions` is not supported. `input_type` (`query`, `document`, `similarity`; default `document`)
//! picks the framing the embedding profile applies. Nothing is stored; nothing from the Brain or Diary is read.
//! The account's request rate and running-request cap apply as for chat. Logs are counts only.

use crate::gateway::error;
use crate::App;
use axum::body::Body;
use axum::http::{header, HeaderValue, Response, StatusCode};
use base64::Engine as _;
use prompt_framing::embedding_input::Kind;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Most texts in one request.
pub const MAX_ITEMS: usize = 64;
/// Longest one text, in characters.
pub const MAX_CHARS: usize = 32_768;
/// Most characters in a whole request.
pub const MAX_TOTAL: usize = 262_144;

fn bad(code: &str, message: &str) -> Response<Body> {
    error(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        code,
        message,
    )
}

/// A checked request.
#[derive(Debug, PartialEq)]
pub struct Plan {
    pub texts: Vec<String>,
    pub kind: Kind,
    pub base64: bool,
}

/// Checks the body. Errors are ready-made responses.
pub fn plan(raw: &[u8]) -> Result<Plan, Box<Response<Body>>> {
    let fail = |code: &str, message: &str| Box::new(bad(code, message));
    let Ok(Value::Object(input)) = serde_json::from_slice::<Value>(raw) else {
        return Err(fail("invalid_json", "The body must be a JSON object."));
    };
    match input.get("model").and_then(Value::as_str) {
        None => return Err(fail("missing_model", "`model` is required.")),
        Some("embed") => {}
        Some(_) => {
            return Err(Box::new(error(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                "model_not_found",
                "No such model.",
            )))
        }
    }
    let texts: Vec<String> = match input.get("input") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => {
            if items.len() > MAX_ITEMS {
                return Err(fail(
                    "invalid_input",
                    "`input` must hold 1 to 64 non-empty texts of at most 32768 characters (262144 in all).",
                ));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(fail(
                        "invalid_input",
                        "`input` must be a string or an array of strings.",
                    ));
                };
                out.push(s.to_owned());
            }
            out
        }
        _ => {
            return Err(fail(
                "invalid_input",
                "`input` must be a string or an array of strings.",
            ))
        }
    };
    let total: usize = texts.iter().map(|t| t.chars().count()).sum();
    if texts.is_empty()
        || texts.len() > MAX_ITEMS
        || texts
            .iter()
            .any(|t| t.is_empty() || t.chars().count() > MAX_CHARS)
        || total > MAX_TOTAL
    {
        return Err(fail(
            "invalid_input",
            "`input` must hold 1 to 64 non-empty texts of at most 32768 characters (262144 in all).",
        ));
    }
    if input.get("dimensions").is_some_and(|d| !d.is_null()) {
        return Err(fail("unsupported_value", "`dimensions` is not supported."));
    }
    let base64 = match input.get("encoding_format") {
        None | Some(Value::Null) => false,
        Some(Value::String(f)) if f == "float" => false,
        Some(Value::String(f)) if f == "base64" => true,
        Some(_) => {
            return Err(fail(
                "unsupported_value",
                "`encoding_format` must be float or base64.",
            ))
        }
    };
    let kind = match input.get("input_type") {
        None | Some(Value::Null) => Kind::Document,
        Some(Value::String(k)) if k == "document" => Kind::Document,
        Some(Value::String(k)) if k == "query" => Kind::Query,
        Some(Value::String(k)) if k == "similarity" => Kind::Similarity,
        Some(_) => {
            return Err(fail(
                "unsupported_value",
                "`input_type` must be query, document or similarity.",
            ))
        }
    };
    Ok(Plan {
        texts,
        kind,
        base64,
    })
}

/// The OpenAI-shaped answer for `vectors`; `None` when a value is not finite.
pub fn body(plan: &Plan, vectors: &[Vec<f32>]) -> Option<Value> {
    if vectors.len() != plan.texts.len() {
        return None;
    }
    // One model makes one length: a batch with mixed lengths is refused whole.
    let width = vectors.first().map_or(0, Vec::len);
    let mut data = Vec::with_capacity(vectors.len());
    for (i, v) in vectors.iter().enumerate() {
        if v.len() != width || v.is_empty() || v.iter().any(|x| !x.is_finite()) {
            return None;
        }
        let embedding = if plan.base64 {
            let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            Value::String(base64::engine::general_purpose::STANDARD.encode(bytes))
        } else {
            json!(v)
        };
        data.push(json!({"object": "embedding", "index": i, "embedding": embedding}));
    }
    // A count the caller can budget with, not the engine's: about four characters a token.
    let tokens: usize = plan
        .texts
        .iter()
        .map(|t| t.chars().count().div_ceil(4))
        .sum();
    Some(json!({
        "object": "list",
        "data": data,
        "model": "embed",
        "usage": {"prompt_tokens": tokens, "total_tokens": tokens},
    }))
}

fn log_counts(status: u16, items: usize, started: Instant) {
    // Counts only: never a text, a vector, a model or an account.
    eprintln!(
        "[gateway] embeddings status={status} items={items} ms={}",
        started.elapsed().as_millis()
    );
}

fn busy() -> Response<Body> {
    let mut res = error(
        StatusCode::SERVICE_UNAVAILABLE,
        "server_error",
        "embedding_unavailable",
        "Embeddings are not available right now; try again shortly.",
    );
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    res
}

fn is_loopback_host(host: Option<&url::Host<&str>>) -> bool {
    match host {
        Some(url::Host::Domain(d)) => d.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

/// Whether two parsed URLs name the same scheme, port, and host, normalizing loopback aliases
/// (`localhost`, `127.0.0.1`, `[::1]`) and trailing domain dots.
fn same_origin_normalized(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    if a.scheme() != b.scheme() {
        return false;
    }
    let (Some(pa), Some(pb)) = (a.port_or_known_default(), b.port_or_known_default()) else {
        return false;
    };
    if pa != pb {
        return false;
    }
    let (ha, hb) = (a.host(), b.host());
    if is_loopback_host(ha.as_ref()) && is_loopback_host(hb.as_ref()) {
        return true;
    }
    match (ha, hb) {
        (Some(url::Host::Domain(da)), Some(url::Host::Domain(db))) => da
            .trim_end_matches('.')
            .eq_ignore_ascii_case(db.trim_end_matches('.')),
        (Some(ha), Some(hb)) => ha == hb,
        _ => false,
    }
}

/// Whether `embed_base_url` matches the operator-configured dedicated `EMBEDDING_SERVICE_URL`
/// (by `embedding_worker::service::same_address` or normalized origin).
fn is_dedicated_service(embed_base_url: Option<&str>, dedicated_service_url: Option<&str>) -> bool {
    let Some(embed) = embed_base_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(dedicated) = dedicated_service_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let (Ok(e), Ok(d)) = (reqwest::Url::parse(embed), reqwest::Url::parse(dedicated)) else {
        return false;
    };
    embedding_worker::service::same_address(Some(embed), Some(dedicated))
        || same_origin_normalized(&e, &d)
}

/// Whether an embedding target must go through the chat inference gate lease and `has_agent_token()`
/// guard. Fails closed: loopback aliases (`localhost`/`127.0.0.1`/`[::1]`) on the same scheme+port
/// always share the gate, and the gate lease is skipped ONLY when `embed_base_url` is on a distinct
/// origin from `gate_base` AND matches the operator-configured dedicated `EMBEDDING_SERVICE_URL`.
pub(crate) fn shares_gate(
    embed_base_url: Option<&str>,
    gate_base: &str,
    dedicated_service_url: Option<&str>,
) -> bool {
    let Some(embed) = embed_base_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let (Ok(e), Ok(g)) = (reqwest::Url::parse(embed), reqwest::Url::parse(gate_base)) else {
        return true;
    };
    if same_origin_normalized(&e, &g) {
        return true;
    }
    !is_dedicated_service(Some(embed), dedicated_service_url)
}

/// Answers one embeddings request for `account` on `lane`.
pub async fn embed(
    app: &Arc<App>,
    account: &str,
    lane: crate::inference_queue::Lane,
    diary_tainted: bool,
    raw: &[u8],
) -> Response<Body> {
    let started = Instant::now();
    let plan = match plan(raw) {
        Ok(p) => p,
        Err(refusal) => return *refusal,
    };
    if diary_tainted && crate::hermes_diary_bridge::verify_app_default_upstream_local(app).is_err()
    {
        return crate::gateway::diary_tainted_refused();
    }
    let Some(target) = crate::chat_framing_suggest_native::embedding_target(app).await else {
        log_counts(503, plan.texts.len(), started);
        return busy();
    };
    // Dispatch-time credential taint enforcement against the resolved embedding target upstream
    // URL (BOTH `provider_egress` op 1 AND op 7).
    if diary_tainted {
        let def_id = app.config.default_provider_row.0.as_str();
        let resolved_url = target
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| app.config.maint.gate.as_ref().map(|g| g.base()))
            .or_else(|| app.config.default_provider_row.1.get("baseUrl").as_str())
            .unwrap_or("");
        if crate::hermes_diary_bridge::verify_upstream_url_local(resolved_url, def_id).is_err() {
            return crate::gateway::diary_tainted_refused();
        }
    }
    // When the active embedding target runs on the shared inference engine (no dedicated `baseUrl`,
    // same normalized origin / loopback alias as the gate, or any URL not matching the operator-
    // configured dedicated `EMBEDDING_SERVICE_URL`), ask the inference gate for a place on `lane`
    // (`user` only for an admin-issued owner-class token, `agent` for ordinary tokens). Skip the
    // chat-gate lease ONLY when the target matches the dedicated `EMBEDDING_SERVICE_URL` on a
    // distinct origin.
    let dedicated_service = app.config.embedding_admin.service_base();
    let lease_gate = match app.config.maint.gate.clone() {
        Some(gate)
            if shares_gate(
                target.base_url.as_deref(),
                gate.base(),
                dedicated_service.as_deref(),
            ) =>
        {
            if !gate.has_lane_token(lane) {
                log_counts(503, plan.texts.len(), started);
                return crate::gateway_chat::not_configured();
            }
            Some(gate)
        }
        None if target
            .base_url
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
            || !is_dedicated_service(target.base_url.as_deref(), dedicated_service.as_deref()) =>
        {
            log_counts(503, plan.texts.len(), started);
            return crate::gateway_chat::not_configured();
        }
        _ => None,
    };
    let Some(_slot) = crate::gateway_chat::acquire_slot(app, account) else {
        return crate::gateway_chat::too_many_streams();
    };
    let items = plan.texts.len();
    let max_wait = Duration::from_secs(app.config.gateway_max_wait_s);
    let work = async {
        let lease = if let Some(gate) = lease_gate {
            let queued = crate::inference_queue::Queued {
                lane,
                ticket: crate::inference_queue::new_ticket(),
            };
            // `Ok(None)`: no gate answers at the engine address, so the work runs without a lease.
            crate::inference_queue::QUEUED
                .scope(queued, gate.lease(&target.model))
                .await
                .ok()?
        } else {
            None
        };
        let texts: Vec<(Kind, String)> =
            plan.texts.iter().map(|t| (plan.kind, t.clone())).collect();
        let vectors =
            crate::chat_framing_suggest_native::embed_texts_for(app, &target, texts).await;
        drop(lease);
        vectors
    };
    let Ok(Some(vectors)) = tokio::time::timeout(max_wait, work).await else {
        log_counts(503, items, started);
        return busy();
    };
    let Some(answer) = body(&plan, &vectors) else {
        log_counts(502, items, started);
        return error(
            StatusCode::BAD_GATEWAY,
            "server_error",
            "upstream_error",
            "The model did not answer.",
        );
    };
    log_counts(200, items, started);
    crate::reply::json(StatusCode::OK, &answer, true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn p(v: Value) -> Result<Plan, u16> {
        plan(v.to_string().as_bytes()).map_err(|r| r.status().as_u16())
    }

    #[test]
    fn input_is_one_text_or_a_bounded_array_of_texts() {
        let ok = p(json!({"model": "embed", "input": "hi"})).unwrap();
        assert_eq!(ok.texts, ["hi"]);
        assert_eq!(ok.kind, Kind::Document);
        assert!(!ok.base64);
        let many = p(json!({"model":"embed","input":["a","b"],"input_type":"query","encoding_format":"base64"})).unwrap();
        assert_eq!(
            (many.texts.len(), many.kind, many.base64),
            (2, Kind::Query, true)
        );
        for bad in [
            json!({"input": "x"}),
            json!({"model": "embed"}),
            json!({"model": "embed", "input": 5}),
            json!({"model": "embed", "input": [1, 2]}),
            json!({"model": "embed", "input": [[1, 2]]}),
            json!({"model": "embed", "input": []}),
            json!({"model": "embed", "input": ""}),
            json!({"model": "embed", "input": ["a", ""]}),
            json!({"model": "embed", "input": vec!["x"; MAX_ITEMS + 1]}),
            json!({"model": "embed", "input": "x".repeat(MAX_CHARS + 1)}),
            json!({"model": "embed", "input": "x", "dimensions": 8}),
            json!({"model": "embed", "input": "x", "encoding_format": "int8"}),
            json!({"model": "embed", "input": "x", "input_type": "nope"}),
            json!({"model": "embed", "input": "x", "input_type": 7}),
            json!({"model": "embed", "input": "x", "encoding_format": 5}),
            json!({"model": "embed", "input": "x", "encoding_format": ["float"]}),
        ] {
            assert_eq!(p(bad.clone()), Err(400), "{bad}");
        }
        assert_eq!(p(json!({"model": "other", "input": "x"})), Err(404));
        // The total is bounded as well.
        let big = vec!["x".repeat(MAX_CHARS); 9];
        assert_eq!(p(json!({"model": "embed", "input": big})), Err(400));
        assert_eq!(plan(b"nope").unwrap_err().status().as_u16(), 400);
    }

    #[test]
    fn the_answer_is_openai_shaped_floats_or_base64() {
        let plan = Plan {
            texts: vec!["abcd".into(), "abcde".into()],
            kind: Kind::Document,
            base64: false,
        };
        let v = body(&plan, &[vec![1.0, 0.5], vec![0.0, 2.0]]).unwrap();
        assert_eq!(v["model"], "embed");
        assert_eq!(v["data"][1]["index"], 1);
        assert_eq!(v["data"][0]["embedding"], json!([1.0, 0.5]));
        assert_eq!(v["usage"]["prompt_tokens"], 3);
        let b64 = Plan {
            base64: true,
            ..plan
        };
        let v = body(&b64, &[vec![1.0], vec![2.0]]).unwrap();
        let raw = base64::engine::general_purpose::STANDARD
            .decode(v["data"][0]["embedding"].as_str().unwrap())
            .unwrap();
        assert_eq!(raw, 1.0f32.to_le_bytes());
        // A short answer, an empty vector or a non-finite number is not passed on.
        assert!(body(&b64, &[vec![1.0]]).is_none());
        // Mixed lengths in one batch: the whole batch is refused.
        assert!(body(&b64, &[vec![1.0], vec![1.0, 2.0]]).is_none());
        assert!(body(&b64, &[vec![], vec![1.0]]).is_none());
        assert!(body(&b64, &[vec![f32::NAN], vec![1.0]]).is_none());
    }

    #[test]
    fn shares_gate_matches_shared_engine_and_skips_dedicated_embed_service() {
        let dedicated = Some("http://127.0.0.1:18080");
        assert!(shares_gate(None, "http://127.0.0.1:8080", dedicated));
        assert!(shares_gate(Some(""), "http://127.0.0.1:8080", dedicated));
        assert!(shares_gate(Some("   "), "http://127.0.0.1:8080", dedicated));
        assert!(shares_gate(
            Some("http://127.0.0.1:8080/v1"),
            "http://127.0.0.1:8080",
            dedicated
        ));
        assert!(shares_gate(
            Some("http://127.0.0.1:8080/v1/"),
            "http://127.0.0.1:8080/v1",
            dedicated
        ));
        // Distinct URL matching operator-configured EMBEDDING_SERVICE_URL skips chat-gate lease.
        assert!(!shares_gate(
            Some("http://127.0.0.1:18080/v1"),
            "http://127.0.0.1:8080",
            Some("http://127.0.0.1:18080")
        ));
        assert!(!shares_gate(
            Some("http://localhost:18080/v1"),
            "http://127.0.0.1:8080",
            Some("http://127.0.0.1:18080/")
        ));
        assert!(!shares_gate(
            Some("http://embed-service:8080/v1"),
            "http://chat-gate:8080",
            Some("http://embed-service:8080")
        ));
        // Any distinct URL NOT matching EMBEDDING_SERVICE_URL (or when unset) fails closed.
        assert!(shares_gate(
            Some("http://127.0.0.1:18080/v1"),
            "http://127.0.0.1:8080",
            None
        ));
        assert!(shares_gate(
            Some("http://127.0.0.1:19090/v1"),
            "http://127.0.0.1:8080",
            dedicated
        ));
        assert!(shares_gate(
            Some("http://192.0.2.10:8080/v1"),
            "http://127.0.0.1:8080",
            dedicated
        ));
        assert!(shares_gate(
            Some("https://127.0.0.1:18080/v1"),
            "http://127.0.0.1:8080",
            dedicated
        ));
        assert!(!is_dedicated_service(Some("   "), dedicated));
    }

    #[test]
    fn shares_gate_treats_loopback_aliases_as_shared() {
        // Loopback aliases on the same scheme+port ALWAYS share the gate, even if EMBEDDING_SERVICE_URL
        // were misconfigured to point at one of them.
        assert!(shares_gate(
            Some("http://localhost:8080/v1"),
            "http://127.0.0.1:8080",
            Some("http://localhost:8080")
        ));
        assert!(shares_gate(
            Some("http://[::1]:8080/v1"),
            "http://127.0.0.1:8080",
            Some("http://[::1]:8080")
        ));
        assert!(shares_gate(
            Some("http://127.0.0.1:8080/v1"),
            "http://localhost:8080",
            Some("http://127.0.0.1:8080")
        ));
        assert!(shares_gate(
            Some("http://[::1]:8080/v1"),
            "http://localhost:8080",
            None
        ));
        assert!(shares_gate(
            Some("http://localhost.:8080/v1"),
            "http://[::1]:8080",
            None
        ));
    }
}
