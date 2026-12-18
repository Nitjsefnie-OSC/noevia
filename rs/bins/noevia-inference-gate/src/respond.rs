//! The gate's own answers.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use inference_admission::Refusal;

/// A JSON answer with `status`.
pub(crate) fn json(status: u16, value: &serde_json::Value) -> Response {
    let mut response = Response::new(Body::from(value.to_string()));
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response
        .headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    response
}

/// A refusal in the chat-completions error shape clients already read, with a stable code.
pub(crate) fn refusal(refusal: Refusal) -> Response {
    let retry_after = if refusal == Refusal::AutomatedLoadDenied {
        Some(30)
    } else if refusal.retryable() {
        Some(2)
    } else {
        None
    };
    refusal_with(refusal, refusal.message(), refusal.retryable(), retry_after)
}

/// A refusal with a context-specific message, retryability, and `Retry-After` duration.
pub(crate) fn refusal_with(
    refusal: Refusal,
    message: &str,
    retryable: bool,
    retry_after_secs: Option<u64>,
) -> Response {
    let body = serde_json::json!({
        "error": {
            "code": refusal.code(),
            "message": message,
            "type": "gate_error",
            "retryable": retryable,
        }
    });
    let mut response = json(refusal.http_status(), &body);
    if let Ok(code) = HeaderValue::from_str(refusal.code()) {
        response.headers_mut().insert("x-noevia-gate-refusal", code);
    }
    if retryable {
        if let Some(secs) = retry_after_secs {
            if let Ok(val) = HeaderValue::from_str(&secs.to_string()) {
                response.headers_mut().insert("retry-after", val);
            }
        }
    }
    response
}

/// A plain status with no body.
pub(crate) fn empty(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}
