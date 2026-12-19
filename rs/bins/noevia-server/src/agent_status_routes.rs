//! `GET /api/agent/status`: the always-online agent's status for the admin's Agent pane
//! (web/src/v2/data/agent-status.ts, schemaVersion 1). Administrators only, read-only, counts only.
//!
//! The status is written by the mind loop on the compute host, where this server cannot reach its
//! loopback. The front asks the inference gate, which serves the file rebuilt
//! (`GET /gate/v1/agent-status`, behind the gate's admin token; `GATE_AGENT_STATUS_FILE` there),
//! and rebuilds it once more with the `agent-status` crate before it answers: integers within fixed
//! bounds, flags, one timestamp shape and identifier-shaped codes, every unknown field dropped, no
//! free text. Nothing of the request reaches the gate.
//!
//! Answers: `403` for anyone who is not an administrator; `200` `{"schemaVersion":1,"available":false}`
//! when there is nothing to read (no gate, no admin token for it, or a gate that has no such route),
//! which the page shows as "not available here" (not a 404: a browser logs one as an error on every
//! visit); `503` when the gate has the route but no usable status (the loop is down or wrote
//! something that is not a status); `200` with the body otherwise.

use axum::http::StatusCode;
use serde_json::{json, Value};

pub const PATH: &str = "/api/agent/status";

/// What the gate answered to `GET /gate/v1/agent-status`.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// A 200 with a JSON body.
    Body(Value),
    /// No such route, no gate, or no way to ask (404, or no admin token held).
    Absent,
    /// The gate has the route but gave no usable body (an error status, no answer, a body too large
    /// or not JSON).
    Unavailable,
}

/// The status and body of the answer for a gate read: nothing is passed on except the rebuilt status.
pub fn answer(read: &Read) -> (StatusCode, Value) {
    match read {
        Read::Absent => (
            StatusCode::OK,
            json!({ "schemaVersion": 1, "available": false }),
        ),
        Read::Unavailable => unavailable(),
        Read::Body(doc) => match agent_status::sanitize(doc) {
            Some(body) => (StatusCode::OK, body),
            None => unavailable(),
        },
    }
}

fn unavailable() -> (StatusCode, Value) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": "The agent status could not be read" }),
    )
}

/// `GET /api/agent/status`, after the session gate.
pub async fn serve(
    app: &std::sync::Arc<crate::App>,
    admin: bool,
) -> axum::http::Response<axum::body::Body> {
    if !admin {
        return crate::reply::error(
            StatusCode::FORBIDDEN,
            "Administrator required for the agent status",
            true,
        );
    }
    let read = match app.config.maint.gate.as_ref() {
        Some(gate) => gate.agent_status().await,
        None => Read::Absent,
    };
    let (status, body) = answer(&read);
    crate::reply::json(status, &body, true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn gate_doc() -> Value {
        json!({
            "schemaVersion": 1, "state": "idle", "lastTickUtc": "2026-12-11T23:45:11Z",
            "lastTickOutcome": "slot_busy", "tickCount": 3,
            "queue": {"waiting": 0, "userWaiting": 0, "running": 1, "swapping": false, "etaS": null,
                      "source": "synthetic-leak"},
            "counts": {"activeItems": 1, "shortTermMemories": 2, "longTermMemories": 3,
                       "verifiedMethods": 4, "toolsBuilt": 5, "diaryLaneEnabled": false,
                       "diaryProfileEntries": 0},
            "recentActions": [{"tsUtcMs": 5, "kind": "wake_skipped", "reasonCode": "Say hello to me", "ok": true}],
            "extra": "synthetic-leak",
        })
    }

    #[test]
    fn a_good_gate_body_is_rebuilt_not_passed_on() {
        let (status, body) = answer(&Read::Body(gate_doc()));
        assert_eq!(status, StatusCode::OK);
        assert!(!body.to_string().contains("leak"), "{body}");
        assert_eq!(body["schemaVersion"], 1);
        assert_eq!(body["queue"]["waiting"], 0);
        assert!(body["queue"].get("source").is_none());
        assert_eq!(body["recentActions"][0]["reasonCode"], Value::Null);
        assert_eq!(body["counts"]["toolsBuilt"], 5);
    }

    #[test]
    fn a_body_that_is_not_a_status_is_unavailable() {
        for bad in [
            json!({"schemaVersion": 2, "state": "idle"}),
            json!({"schemaVersion": 1, "state": "free text"}),
            json!(["synthetic-leak"]),
            json!("synthetic-leak"),
            json!(null),
        ] {
            let (status, body) = answer(&Read::Body(bad));
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(!body.to_string().contains("leak"), "{body}");
        }
    }

    #[test]
    fn nothing_to_read_and_nothing_usable_answer_differently() {
        assert_eq!(
            answer(&Read::Absent),
            (
                StatusCode::OK,
                json!({ "schemaVersion": 1, "available": false })
            )
        );
        assert_eq!(
            answer(&Read::Unavailable).0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
