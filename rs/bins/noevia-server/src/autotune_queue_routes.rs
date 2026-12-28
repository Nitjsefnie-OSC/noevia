//! The auto-tune queue: models whose download asked for a placement, waiting for an owner's OK.
//!
//! - `GET /api/models/autotune/queue`: `{items:[{id, model, repo, file, state, reason, card}]}`,
//!   newest download first. 404 without the tuning engine or the model management service.
//! - `POST /api/models/autotune/queue/{id}/start` `{confirmPause:true}`: keeps the model's card files
//!   beside the tuner and starts that one tune, within the download's placement.
//!
//! Administrators only. Nothing here starts by itself, and no tune changes which model is in use.
//! The records are the model management service's (`/api/v1/setups`).

use crate::autoengine_tune::{Layout, QueueErrorKind};
use crate::egress::{PhaseTimings, TimedGetErrorKind, TimedGetResult};
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use js_json::{wtf16, JValue};
use serde_json::{json, Value};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PATH: &str = "/api/models/autotune/queue";
/// The route pattern of one item's start.
pub const START: &str = "/api/models/autotune/queue/{id}/start";
/// Slow-request threshold (ms) for emitting diagnostic lines on successful `GET` responses.
pub const SLOW_THRESHOLD_MS: u64 = 1_000;
const UNAVAILABLE: &str = "Auto-tune is unavailable";
const NOT_ADMIN: &str = "administrator required";
const NO_RECORDS: &str = "The model management service did not answer.";
const BODY_LIMIT: usize = 1024;
const RECORDS_ANSWER_CAP: usize = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(10);
const CARD_DEADLINE: Duration = Duration::from_secs(75);

/// Which branch of `GET /api/models/autotune/queue` produced the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueDiagBranch {
    /// Normal 200 response.
    Ok,
    /// `records(app)` failed to read `/api/v1/setups` from the model management service (`502`).
    Records,
    /// `tuner.queue(&records)` failed (`502`).
    TunerQueue,
}

impl QueueDiagBranch {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Records => "records",
            Self::TunerQueue => "tuner_queue",
        }
    }
}

/// Strictly code/enum-only failure classification for `GET /api/models/autotune/queue`.
/// Never carries response bodies, error text, model names, hostnames, IPs, URLs, or credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueDiagErrorKind {
    None,
    Unconfigured,
    InvalidRequest,
    EgressRefused,
    DnsFailed,
    ConnectFailed,
    Timeout,
    Io,
    Non200,
    Parse,
    RouterUnavailable,
    GuardsFailed,
}

impl QueueDiagErrorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Unconfigured => "unconfigured",
            Self::InvalidRequest => "invalid_request",
            Self::EgressRefused => "egress_refused",
            Self::DnsFailed => "dns_failed",
            Self::ConnectFailed => "connect_failed",
            Self::Timeout => "timeout",
            Self::Io => "io",
            Self::Non200 => "non_200",
            Self::Parse => "parse",
            Self::RouterUnavailable => "router_unavailable",
            Self::GuardsFailed => "guards_failed",
        }
    }

    const fn from_timed_get(kind: TimedGetErrorKind) -> Self {
        match kind {
            TimedGetErrorKind::InvalidRequest => Self::InvalidRequest,
            TimedGetErrorKind::EgressRefused => Self::EgressRefused,
            TimedGetErrorKind::DnsFailed => Self::DnsFailed,
            TimedGetErrorKind::ConnectFailed => Self::ConnectFailed,
            TimedGetErrorKind::Timeout => Self::Timeout,
            TimedGetErrorKind::Io => Self::Io,
        }
    }

    const fn from_tuner_queue(kind: QueueErrorKind) -> Self {
        match kind {
            QueueErrorKind::RouterUnavailable => Self::RouterUnavailable,
            QueueErrorKind::GuardsFailed => Self::GuardsFailed,
        }
    }
}

/// Structured numeric/enum diagnostic for `GET /api/models/autotune/queue`.
/// By construction holds only HTTP status codes, fixed enum tags, and millisecond timings — never
/// response text, error messages, model names, hostnames, IPs, URLs, or session data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueDiag {
    pub status: u16,
    pub branch: QueueDiagBranch,
    pub error_kind: QueueDiagErrorKind,
    pub upstream_status: Option<u16>,
    pub dns_ms: u64,
    pub connect_ms: u64,
    pub request_ms: u64,
    pub tuner_ms: u64,
    pub total_ms: u64,
}

impl QueueDiag {
    /// Serializes a single structured JSON log line containing ONLY event name, numeric codes,
    /// fixed enum tags, and millisecond timings.
    pub fn format_log_line(&self) -> String {
        json!({
            "event": "autotune_queue_diag",
            "status": self.status,
            "branch": self.branch.as_str(),
            "error_kind": self.error_kind.as_str(),
            "upstream_status": self.upstream_status,
            "dns_ms": self.dns_ms,
            "connect_ms": self.connect_ms,
            "request_ms": self.request_ms,
            "tuner_ms": self.tuner_ms,
            "total_ms": self.total_ms,
        })
        .to_string()
    }

    /// Emits diagnostics on any error response (`403` egress refusal, `502` gateway failure) and
    /// on slow requests (`total_ms >= SLOW_THRESHOLD_MS`) so retried DNS stalls that still return
    /// 200 are captured.
    pub const fn should_log(&self) -> bool {
        self.status >= 400 || self.total_ms >= SLOW_THRESHOLD_MS
    }
}

fn duration_to_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Non-panicking stderr write (ignores EPIPE / broken pipe).
fn emit_diag(diag: &QueueDiag) {
    if diag.should_log() {
        let _ = writeln!(std::io::stderr(), "{}", diag.format_log_line());
    }
}

/// The item id of a start path.
pub fn start_id(path: &str) -> Option<&str> {
    path.strip_prefix(PATH)?
        .strip_prefix('/')?
        .strip_suffix("/start")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

pub fn matches(path: &str) -> bool {
    path == PATH || start_id(path).is_some()
}

fn error(status: StatusCode, message: &str) -> Response<Body> {
    reply::error(status, message, true)
}

fn text(status: u16, body: &JValue) -> Response<Body> {
    reply::json_text(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        wtf16::stringify(body).unwrap_or_default(),
        true,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RecordsFetchError {
    kind: QueueDiagErrorKind,
    upstream_status: Option<u16>,
    timings: PhaseTimings,
}

/// The model management service's setup records, with separate DNS/connect/request timings and
/// code-only failure classification.
async fn records_diagnosed(app: &App) -> Result<(Vec<Value>, PhaseTimings), RecordsFetchError> {
    let settings = &app.config.model_manager;
    let Some(base) = settings.loader_url.as_deref().filter(|u| !u.is_empty()) else {
        return Err(RecordsFetchError {
            kind: QueueDiagErrorKind::Unconfigured,
            upstream_status: None,
            timings: PhaseTimings::default(),
        });
    };
    let mut headers = Vec::new();
    if let Some(token) = &settings.loader_token {
        let Ok(mut value) = reqwest::header::HeaderValue::from_str(token) else {
            return Err(RecordsFetchError {
                kind: QueueDiagErrorKind::InvalidRequest,
                upstream_status: None,
                timings: PhaseTimings::default(),
            });
        };
        value.set_sensitive(true);
        headers.push((
            reqwest::header::HeaderName::from_static("x-model-loader-token"),
            value,
        ));
    }
    let url = format!("{}/api/v1/setups", base.trim_end_matches('/'));
    match crate::egress::timed_get_capped(&url, &headers, DEADLINE, RECORDS_ANSWER_CAP).await {
        TimedGetResult::Error { kind, timings } => Err(RecordsFetchError {
            kind: QueueDiagErrorKind::from_timed_get(kind),
            upstream_status: None,
            timings,
        }),
        TimedGetResult::Response {
            status,
            body,
            timings,
        } => {
            if status != 200 {
                return Err(RecordsFetchError {
                    kind: QueueDiagErrorKind::Non200,
                    upstream_status: Some(status),
                    timings,
                });
            }
            let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
                return Err(RecordsFetchError {
                    kind: QueueDiagErrorKind::Parse,
                    upstream_status: Some(status),
                    timings,
                });
            };
            let Some(items) = parsed.get("items").and_then(Value::as_array) else {
                return Err(RecordsFetchError {
                    kind: QueueDiagErrorKind::Parse,
                    upstream_status: Some(status),
                    timings,
                });
            };
            Ok((items.clone(), timings))
        }
    }
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let total_start = Instant::now();
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gate_path = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if id.user.role != server_auth::Role::Admin {
        return error(StatusCode::FORBIDDEN, NOT_ADMIN);
    }
    let Some(tuner) = app.config.autoengine.clone() else {
        return error(StatusCode::NOT_FOUND, UNAVAILABLE);
    };
    if !app.config.models.model_loader {
        return error(StatusCode::NOT_FOUND, UNAVAILABLE);
    }
    let start = start_id(&path).and_then(server_projects::js::decode_uri_component);
    let wanted = if start.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    if parts.method != wanted {
        return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let confirm = match &start {
        None => None,
        Some(_) => {
            let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
                return error(StatusCode::PAYLOAD_TOO_LARGE, "That request is too large.");
            };
            let sent: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Some(sent.get("confirmPause") == Some(&Value::Bool(true)))
        }
    };
    if confirm == Some(false) {
        return error(
            StatusCode::BAD_REQUEST,
            "Confirm that local chat pauses while the tune runs.",
        );
    }
    let (records, records_timings) = match records_diagnosed(app).await {
        Ok(pair) => pair,
        Err(fetch_err) => {
            if start.is_none() {
                let diag_status = if fetch_err.kind == QueueDiagErrorKind::EgressRefused {
                    StatusCode::FORBIDDEN.as_u16()
                } else {
                    StatusCode::BAD_GATEWAY.as_u16()
                };
                let diag = QueueDiag {
                    status: diag_status,
                    branch: QueueDiagBranch::Records,
                    error_kind: fetch_err.kind,
                    upstream_status: fetch_err.upstream_status,
                    dns_ms: fetch_err.timings.dns_ms,
                    connect_ms: fetch_err.timings.connect_ms,
                    request_ms: fetch_err.timings.request_ms,
                    tuner_ms: 0,
                    total_ms: duration_to_ms(total_start.elapsed()),
                };
                tuner.record_queue_diag(diag);
                emit_diag(&diag);
            }
            return error(StatusCode::BAD_GATEWAY, NO_RECORDS);
        }
    };
    let Some(model) = start else {
        let tuner_start = Instant::now();
        return match tuner.queue_diagnosed(&records).await {
            Ok(items) => {
                let diag = QueueDiag {
                    status: StatusCode::OK.as_u16(),
                    branch: QueueDiagBranch::Ok,
                    error_kind: QueueDiagErrorKind::None,
                    upstream_status: Some(StatusCode::OK.as_u16()),
                    dns_ms: records_timings.dns_ms,
                    connect_ms: records_timings.connect_ms,
                    request_ms: records_timings.request_ms,
                    tuner_ms: duration_to_ms(tuner_start.elapsed()),
                    total_ms: duration_to_ms(total_start.elapsed()),
                };
                tuner.record_queue_diag(diag);
                emit_diag(&diag);
                reply::json_text(StatusCode::OK, json!({ "items": items }).to_string(), true)
            }
            Err(err) => {
                let diag = QueueDiag {
                    status: StatusCode::BAD_GATEWAY.as_u16(),
                    branch: QueueDiagBranch::TunerQueue,
                    error_kind: QueueDiagErrorKind::from_tuner_queue(err.kind),
                    upstream_status: err.upstream_status,
                    dns_ms: records_timings.dns_ms,
                    connect_ms: records_timings.connect_ms,
                    request_ms: records_timings.request_ms,
                    tuner_ms: duration_to_ms(tuner_start.elapsed()),
                    total_ms: duration_to_ms(total_start.elapsed()),
                };
                tuner.record_queue_diag(diag);
                emit_diag(&diag);
                error(StatusCode::BAD_GATEWAY, err.message)
            }
        };
    };
    let Some(record) = records
        .iter()
        .find(|r| r.get("section").and_then(Value::as_str) == Some(model.as_str()))
    else {
        return error(StatusCode::NOT_FOUND, "That model is not in the queue.");
    };
    let router_path = tuner.router_path_for(&model).await;
    match tuner.protection_for(&model, router_path.as_deref()).await {
        Ok(Some(protection)) => return error(StatusCode::CONFLICT, protection.reason()),
        Err(err) => {
            return error(
                StatusCode::from_u16(err.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                err.message(),
            );
        }
        Ok(None) => {}
    }
    let layout = match record.get("mode").and_then(Value::as_str) {
        Some("single-gpu") => Layout::OneCard,
        Some("all-gpus") => Layout::AllCards,
        _ => Layout::Free,
    };
    // The card's files, so the tune carries its sampling. A card that cannot be read now does not
    // hold the tune: the download already wrote the card's settings.
    let card = format!(
        "/api/v1/setups/{}/card",
        crate::model_manager_scan::encode_component(&model)
    );
    if let Some((200, card)) =
        crate::model_routes::manager(app, Method::GET, &card, None, CARD_DEADLINE).await
    {
        let (keeper, name) = (Arc::clone(&tuner), model.clone());
        let _ = tokio::task::spawn_blocking(move || keeper.store_card(&name, &card)).await;
    }
    let body = JValue::obj([
        ("model", JValue::from(model.as_str())),
        ("confirmPause", JValue::Bool(true)),
    ]);
    let (status, answer) = tuner.start_within(&body, layout).await;
    text(status, &answer)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_queue_paths_match() {
        assert!(matches(PATH));
        assert_eq!(
            start_id("/api/models/autotune/queue/a%20b/start"),
            Some("a%20b")
        );
        for other in [
            "/api/models/autotune/queue/",
            "/api/models/autotune/queue//start",
            "/api/models/autotune/queue/a/b/start",
            "/api/models/autotune/queue/a",
            "/api/models/autotune/queuex/a/start",
            "/api/models/autotune",
        ] {
            assert!(!matches(other), "{other}");
        }
    }

    #[test]
    fn diag_log_line_emits_strict_codes_and_timings_only() {
        let records_diag = QueueDiag {
            status: 502,
            branch: QueueDiagBranch::Records,
            error_kind: QueueDiagErrorKind::Non200,
            upstream_status: Some(503),
            dns_ms: 4,
            connect_ms: 2,
            request_ms: 11,
            tuner_ms: 0,
            total_ms: 19,
        };
        assert!(records_diag.should_log());
        let line = records_diag.format_log_line();
        let parsed: Value = serde_json::from_str(&line).unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(
            obj.len(),
            10,
            "unexpected extra fields in diagnostic log: {line}"
        );
        assert_eq!(obj["event"], "autotune_queue_diag");
        assert_eq!(obj["status"], 502);
        assert_eq!(obj["branch"], "records");
        assert_eq!(obj["error_kind"], "non_200");
        assert_eq!(obj["upstream_status"], 503);
        assert_eq!(obj["dns_ms"], 4);
        assert_eq!(obj["connect_ms"], 2);
        assert_eq!(obj["request_ms"], 11);
        assert_eq!(obj["tuner_ms"], 0);
        assert_eq!(obj["total_ms"], 19);

        let tuner_diag = QueueDiag {
            status: 502,
            branch: QueueDiagBranch::TunerQueue,
            error_kind: QueueDiagErrorKind::RouterUnavailable,
            upstream_status: None,
            dns_ms: 0,
            connect_ms: 1,
            request_ms: 3,
            tuner_ms: 8001,
            total_ms: 8006,
        };
        assert!(tuner_diag.should_log());
        let tuner_line = tuner_diag.format_log_line();
        let parsed_tuner: Value = serde_json::from_str(&tuner_line).unwrap();
        assert_eq!(parsed_tuner["branch"], "tuner_queue");
        assert_eq!(parsed_tuner["error_kind"], "router_unavailable");
        assert!(parsed_tuner["upstream_status"].is_null());
        assert!(!tuner_line.contains("message"));
        assert!(!tuner_line.contains("model server"));
    }

    #[test]
    fn diag_should_log_only_on_5xx_or_slow_threshold() {
        let fast_ok = QueueDiag {
            status: 200,
            branch: QueueDiagBranch::Ok,
            error_kind: QueueDiagErrorKind::None,
            upstream_status: Some(200),
            dns_ms: 0,
            connect_ms: 1,
            request_ms: 5,
            tuner_ms: 4,
            total_ms: 12,
        };
        assert!(!fast_ok.should_log());

        let slow_ok = QueueDiag {
            dns_ms: 5002,
            total_ms: SLOW_THRESHOLD_MS,
            ..fast_ok
        };
        assert!(slow_ok.should_log());

        let failure = QueueDiag {
            status: 502,
            branch: QueueDiagBranch::Records,
            error_kind: QueueDiagErrorKind::DnsFailed,
            upstream_status: None,
            dns_ms: 5,
            connect_ms: 0,
            request_ms: 0,
            tuner_ms: 0,
            total_ms: 6,
        };
        assert!(failure.should_log());

        let egress_refused = QueueDiag {
            status: 403,
            branch: QueueDiagBranch::Records,
            error_kind: QueueDiagErrorKind::EgressRefused,
            upstream_status: None,
            dns_ms: 0,
            connect_ms: 0,
            request_ms: 0,
            tuner_ms: 0,
            total_ms: 1,
        };
        assert!(egress_refused.should_log());
        let parsed_403: Value = serde_json::from_str(&egress_refused.format_log_line()).unwrap();
        assert_eq!(parsed_403["status"], 403);
        assert_eq!(parsed_403["error_kind"], "egress_refused");
    }

    #[test]
    fn timed_get_and_tuner_error_kinds_map_distinctly() {
        let cases = [
            (
                TimedGetErrorKind::InvalidRequest,
                QueueDiagErrorKind::InvalidRequest,
                "invalid_request",
            ),
            (
                TimedGetErrorKind::EgressRefused,
                QueueDiagErrorKind::EgressRefused,
                "egress_refused",
            ),
            (
                TimedGetErrorKind::DnsFailed,
                QueueDiagErrorKind::DnsFailed,
                "dns_failed",
            ),
            (
                TimedGetErrorKind::ConnectFailed,
                QueueDiagErrorKind::ConnectFailed,
                "connect_failed",
            ),
            (
                TimedGetErrorKind::Timeout,
                QueueDiagErrorKind::Timeout,
                "timeout",
            ),
            (TimedGetErrorKind::Io, QueueDiagErrorKind::Io, "io"),
        ];
        for (src, expected, tag) in cases {
            let mapped = QueueDiagErrorKind::from_timed_get(src);
            assert_eq!(mapped, expected);
            assert_eq!(mapped.as_str(), tag);
        }
        assert_eq!(
            QueueDiagErrorKind::from_tuner_queue(QueueErrorKind::RouterUnavailable),
            QueueDiagErrorKind::RouterUnavailable
        );
        assert_eq!(
            QueueDiagErrorKind::from_tuner_queue(QueueErrorKind::GuardsFailed),
            QueueDiagErrorKind::GuardsFailed
        );
    }

    #[tokio::test]
    async fn timed_get_capped_separates_dns_connect_and_http_phases() {
        // 1. Connect refused on closed loopback port (IP literal -> dns_ms == 0).
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);
        let refused = crate::egress::timed_get_capped(
            &format!("http://{closed_addr}/api/v1/setups"),
            &[],
            Duration::from_secs(2),
            RECORDS_ANSWER_CAP,
        )
        .await;
        assert!(
            matches!(
                refused,
                TimedGetResult::Error {
                    kind: TimedGetErrorKind::ConnectFailed,
                    timings: PhaseTimings {
                        dns_ms: 0,
                        request_ms: 0,
                        ..
                    },
                }
            ),
            "expected ConnectFailed with dns_ms=0 and request_ms=0, got {refused:?}"
        );

        // 2. DNS failure on RFC 2606 .invalid hostname -> DnsFailed, connect_ms == 0.
        let dns_err = crate::egress::timed_get_capped(
            "http://nonexistent-autotune-queue-diag.invalid:18080/api/v1/setups",
            &[],
            Duration::from_secs(5),
            RECORDS_ANSWER_CAP,
        )
        .await;
        assert!(
            matches!(
                dns_err,
                TimedGetResult::Error {
                    kind: TimedGetErrorKind::DnsFailed,
                    timings: PhaseTimings {
                        connect_ms: 0,
                        request_ms: 0,
                        ..
                    },
                }
            ),
            "expected DnsFailed with connect_ms=0 and request_ms=0, got {dns_err:?}"
        );

        // 3. Accepted TCP socket that never responds -> Timeout with separate dns/connect/request.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent_addr = silent.local_addr().unwrap();
        let accept_task = tokio::spawn(async move {
            let _held = silent.accept().await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        let timed_out = crate::egress::timed_get_capped(
            &format!("http://{silent_addr}/api/v1/setups"),
            &[],
            Duration::from_millis(120),
            RECORDS_ANSWER_CAP,
        )
        .await;
        accept_task.abort();
        assert!(
            matches!(
                timed_out,
                TimedGetResult::Error {
                    kind: TimedGetErrorKind::Timeout,
                    timings: PhaseTimings { dns_ms: 0, .. },
                }
            ),
            "expected Timeout with dns_ms=0, got {timed_out:?}"
        );
    }
}
